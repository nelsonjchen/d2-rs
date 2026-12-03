// SPDX-License-Identifier: MPL-2.0
//! MP4 and WebM export from D2 v0.10.1 `d2cli/video_*.go`.
//!
//! Static holds follow `planVideo` / `sample` (`d2cli/video_frames.go`): the
//! output clock is rounded once, a longer single board extends that hold, a
//! longer tour repeats by modulo. A configured positive interval paints the
//! playback progress footer (`animation_progress.go`), a paint-animated board
//! (shape pulse or moving dash) is re-rendered at each sample's local time,
//! and `--watch` returns the first emitted frame as SVG (`watch.go`
//! `withVideoWatchPreview`). Diagrams with scenarios, layers, steps, or step
//! tweens use the display clock in `video_display.rs`: 60 fps samples, shared
//! viewports, linked-layer camera legs, caption holds, and the progress
//! footer. Stdout is staged, then copied with cancellation
//! (`video_stdout.go`); closing the writer wakes a transfer blocked on a full
//! pipe.

use base64::Engine as _;
use d2_rs_export::ExportFormat;
use std::io::{Read, Write};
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
const VIDEO_MAX_FRAME_PIXELS: u64 = 4096 * 2160;
const VIDEO_MAX_MACROBLOCKS_PER_SECOND: u32 = 2_073_600;
const VIDEO_MAX_TOTAL_PIXELS: i64 = 4096 * 2160 * 60 * 5 * 60;
const NANOS_PER_MILLI: u128 = 1_000_000;
const NANOS_PER_SECOND: u128 = 1_000_000_000;
const VIDEO_MAX_DURATION_NANOS: u128 = 3_600 * NANOS_PER_SECOND;

#[derive(Clone)]
pub(crate) struct VideoOptions {
    pub size: Option<(u32, u32)>,
    pub quality: String,
    pub duration: Option<Duration>,
    pub interval_ms: u64,
    pub authored_scale: f64,
    /// `ResolveAnimateProgress`. An implicit 1000 ms video hold does not
    /// paint the footer unless the flag or source config enables it.
    pub progress: bool,
    /// `ResolveAnimateProgressColor`. `None` keeps inverse contrast.
    pub progress_color: Option<[u8; 3]>,
    /// `--watch-preview`: return the first frame as SVG and still write the file.
    /// `d2cli/watch.go` `withVideoWatchPreview`.
    pub watch_preview: bool,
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
    // staged_output.go stages before the rasterizer. A directory, symlink
    // loop, or unwritable new path fails before any frame is drawn.
    let stdout = output.as_os_str() == "-";
    let staged = stage_output(output, stdout)?;
    let mut film = if options.progress {
        PreparedFilm::Progress(render_progress(input, boards, options)?)
    } else {
        render_holds(input, boards, options)?
    };
    if let PreparedFilm::Holds(frames) = &film {
        if frames.is_empty() {
            return Err("video renderer produced no frames".into());
        }
    }
    let mut preview = watch_preview_slot(options);
    if let (Some(preview), PreparedFilm::Holds(frames)) = (preview.as_mut(), &film) {
        let frame = &frames[0];
        preview.observe(frame.width, frame.height, &frame.rgba)?;
    }
    match &mut film {
        PreparedFilm::Holds(frames) => {
            encode_frames(&ffmpeg, &staged.path, format, encoder, crf, frames)?;
        }
        PreparedFilm::Progress(film) => {
            encode_progress(
                &ffmpeg,
                &staged.path,
                format,
                encoder,
                crf,
                film,
                &mut preview,
            )?;
        }
        PreparedFilm::Motion(film) => {
            encode_motion(
                &ffmpeg,
                &staged.path,
                format,
                encoder,
                crf,
                film,
                &mut preview,
            )?;
        }
    }
    finish_video(staged, output, stdout, preview)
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

/// Encode a display-clock timeline. Static holds stay on [`export`].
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
    let mut preview = watch_preview_slot(options);
    if let Some(preview) = preview.as_mut() {
        let frame = &frames[0];
        preview.observe(frame.width, frame.height, &frame.rgba)?;
    }
    if let Err(error) = encode_frames(&ffmpeg, &staged.path, format, encoder, crf, &frames) {
        let _ = std::fs::remove_file(&staged.path);
        return Err(error);
    }
    finish_video(staged, output, stdout, preview)
}

fn finish_video(
    staged: Staged,
    output: &Path,
    stdout: bool,
    preview: Option<WatchPreview>,
) -> Result<Vec<u8>, String> {
    let svg = preview
        .map(|preview| {
            preview
                .svg
                .ok_or_else(|| "video renderer produced no frames".to_owned())
        })
        .transpose()?;
    if stdout {
        // `writeVideoWithStatus`: the movie is copied here. A non-watch caller
        // writes this function's return value to stdout, so only a watch
        // compile may receive the preview SVG.
        publish_stdout(&staged.path)?;
        let preview = svg.unwrap_or_default();
        if preview.is_empty() || !super::WATCH_COMPILE.with(|flag| flag.get()) {
            return Ok(Vec::new());
        }
        return Ok(preview);
    }
    publish(&staged, output)?;
    Ok(svg.unwrap_or_default())
}

struct WatchPreview {
    scale: Option<f64>,
    svg: Option<Vec<u8>>,
}

impl WatchPreview {
    fn observe(&mut self, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
        if self.svg.is_some() {
            return Ok(());
        }
        self.svg = Some(watch_preview_svg(width, height, rgba, self.scale)?);
        Ok(())
    }
}

fn watch_preview_slot(options: &VideoOptions) -> Option<WatchPreview> {
    options.watch_preview.then_some(WatchPreview {
        // main.go:707 nils Scale when --video-size is set, before the wrapper.
        scale: options
            .size
            .is_none()
            .then_some(options.authored_scale)
            .filter(|scale| *scale > 0.0 && scale.is_finite()),
        svg: None,
    })
}

fn observe_preview(
    preview: &mut Option<WatchPreview>,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), String> {
    let Some(preview) = preview else {
        return Ok(());
    };
    preview.observe(width, height, rgba)
}

/// `withVideoWatchPreview`: the first emitted picture, as a nested SVG whose
/// display size is the canvas divided by the CLI scale.
fn watch_preview_svg(
    width: u32,
    height: u32,
    rgba: &[u8],
    scale: Option<f64>,
) -> Result<Vec<u8>, String> {
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4));
    if pixels != Some(rgba.len()) {
        return Err("watch preview: invalid frame".into());
    }
    let mut display_width = f64::from(width);
    let mut display_height = f64::from(height);
    if let Some(scale) = scale.filter(|scale| *scale > 0.0) {
        display_width /= scale;
        display_height /= scale;
    }
    let frame = d2_rs_raster::NrgbaImage {
        pix: rgba.to_vec(),
        stride: width as usize * 4,
        rect: d2_rs_raster::Rect::new(0, 0, i64::from(width), i64::from(height)),
    };
    let png = d2_rs_export::encode_png_frame(&frame)
        .map_err(|error| format!("watch preview: {error}"))?;
    let mut preview = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg"><svg class="d2-svg" width="{}" height="{}" viewBox="0 0 {} {}"><image width="{}" height="{}" href="data:image/png;base64,"#,
        d2_rs_export::fmt_g(display_width),
        d2_rs_export::fmt_g(display_height),
        width,
        height,
        width,
        height,
    )
    .into_bytes();
    preview.extend_from_slice(
        base64::engine::general_purpose::STANDARD
            .encode(&png)
            .as_bytes(),
    );
    preview.extend_from_slice(br#""/></svg></svg>"#);
    Ok(preview)
}

struct Staged {
    path: PathBuf,
    atomic: bool,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.path.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// `stageOutputFile`. Regular and missing targets stage beside the destination
/// so publish can rename. Devices, FIFOs, and symlinks stage in the system
/// temporary directory so rename never replaces them.
fn stage_output(output: &Path, stdout: bool) -> Result<Staged, String> {
    if stdout {
        return Ok(Staged {
            path: tempfile_in(&std::env::temp_dir())?,
            atomic: false,
        });
    }
    if output.as_os_str().is_empty() {
        return Err("open : no such file or directory".to_owned());
    }
    if output.to_string_lossy().ends_with('/') {
        return Err(directory_error(output));
    }
    match std::fs::symlink_metadata(output) {
        Err(error) if is_not_found(&error) => stage_new_file(output),
        Err(error) => Err(go_path_error("lstat", output, &error)),
        Ok(info) if info.is_dir() => Err(directory_error(output)),
        Ok(info) => {
            if info.file_type().is_symlink() {
                match std::fs::metadata(output) {
                    Ok(target) if target.is_dir() => return Err(directory_error(output)),
                    Err(error) if !is_not_found(&error) => {
                        return Err(go_path_error("stat", output, &error));
                    }
                    _ => {}
                }
            }
            if !info.is_file() {
                return stage_non_regular();
            }
            stage_regular(output)
        }
    }
}

fn stage_new_file(output: &Path) -> Result<Staged, String> {
    let directory = parent_dir(output);
    mkdir_all_0755(directory)?;
    Ok(Staged {
        path: tempfile_in(directory)?,
        atomic: true,
    })
}

fn stage_regular(output: &Path) -> Result<Staged, String> {
    let directory = parent_dir(output);
    if let Ok(path) = tempfile_in(directory) {
        return Ok(Staged { path, atomic: true });
    }
    stage_non_regular()
}

fn stage_non_regular() -> Result<Staged, String> {
    Ok(Staged {
        path: tempfile_in(&std::env::temp_dir())?,
        atomic: false,
    })
}

fn parent_dir(output: &Path) -> &Path {
    match output.parent() {
        Some(path) if !path.as_os_str().is_empty() => path,
        _ => Path::new("."),
    }
}

fn directory_error(output: &Path) -> String {
    format!("output path {} is a directory", output.display())
}

fn tempfile_in(directory: &Path) -> Result<PathBuf, String> {
    let mut last = None;
    for _ in 0..16 {
        let name = format!("d2-video-{}-{}.part", std::process::id(), unique_suffix());
        let path = directory.join(name);
        match create_private(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last = Some(go_path_error("open", &path, &error));
            }
            Err(error) => return Err(go_path_error("open", &path, &error)),
        }
    }
    Err(last.unwrap_or_else(|| format!("open {}: file exists", directory.display())))
}

fn create_private(path: &Path) -> Result<(), std::io::Error> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map(|_| ())
}

fn unique_suffix() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

/// `stagedOutputFile.publish`. Rename onto a regular file, preserving a mode
/// other than `0600` when the owner can still read and write it. Anything else
/// is copied so a FIFO or symlink that appeared during render stays in place.
fn publish(staged: &Staged, output: &Path) -> Result<(), String> {
    if let Some(error) = cancellation_error() {
        return Err(error);
    }
    if staged.atomic {
        match std::fs::symlink_metadata(output) {
            Ok(info) if info.is_dir() => return Err(directory_error(output)),
            Ok(info) if info.is_file() => {
                preserve_permissions(&staged.path, &info);
                if std::fs::rename(&staged.path, output).is_ok() {
                    return Ok(());
                }
            }
            Ok(_) => {}
            Err(error) if is_not_found(&error) => {
                if std::fs::rename(&staged.path, output).is_ok() {
                    return Ok(());
                }
            }
            Err(error) => return Err(go_path_error("lstat", output, &error)),
        }
    }
    copy_staged(&staged.path, output)
}

fn preserve_permissions(staged: &Path, info: &std::fs::Metadata) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perm = info.permissions().mode() & 0o777;
        if perm != 0o600 && perm & 0o600 == 0o600 {
            let _ = std::fs::set_permissions(staged, std::fs::Permissions::from_mode(perm));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (staged, info);
    }
}

#[derive(Debug)]
enum CopyStatus {
    Done,
    Failed {
        #[cfg_attr(not(all(test, unix)), allow(dead_code))]
        opened: bool,
        error: String,
    },
}

fn copy_staged(source: &Path, destination: &Path) -> Result<(), String> {
    match copy_staged_status(source, destination) {
        CopyStatus::Done => Ok(()),
        CopyStatus::Failed { error, .. } => Err(error),
    }
}

/// `copyStagedFileWithStatus`. `opened` is false until the destination open
/// succeeds, including a canceled FIFO open that never attached a reader.
fn copy_staged_status(source: &Path, destination: &Path) -> CopyStatus {
    let mut src = match std::fs::File::open(source) {
        Ok(file) => file,
        Err(error) => {
            return CopyStatus::Failed {
                opened: false,
                error: go_path_error("open", source, &error),
            };
        }
    };
    let dst = match open_destination(destination) {
        Ok(file) => file,
        Err(error) => {
            return CopyStatus::Failed {
                opened: false,
                error,
            };
        }
    };
    if let Err(error) = copy_opened(&mut src, &dst, destination) {
        return CopyStatus::Failed {
            opened: true,
            error,
        };
    }
    CopyStatus::Done
}

fn open_destination(path: &Path) -> Result<std::fs::File, String> {
    if let Some(error) = cancellation_error() {
        return Err(error);
    }
    #[cfg(unix)]
    {
        if let Ok(info) = std::fs::metadata(path) {
            use std::os::unix::fs::FileTypeExt;
            if info.file_type().is_fifo() {
                return open_named_pipe_writer(path);
            }
        }
    }
    open_truncating(path)
}

fn open_truncating(path: &Path) -> Result<std::fs::File, String> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    options
        .open(path)
        .map_err(|error| go_path_error("open", path, &error))
}

#[cfg(unix)]
fn open_named_pipe_writer(path: &Path) -> Result<std::fs::File, String> {
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    let mut delay = Duration::from_millis(2);
    let max_delay = Duration::from_millis(25);
    loop {
        if let Some(error) = cancellation_error() {
            return Err(error);
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => {
                let info = file
                    .metadata()
                    .map_err(|error| go_path_error("stat", path, &error))?;
                if info.file_type().is_fifo() {
                    return Ok(file);
                }
                drop(file);
                return open_truncating(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) if is_not_found(&error) => return open_truncating(path),
            Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
                sleep_cancellable(delay)?;
                if delay < max_delay {
                    delay = (delay * 2).min(max_delay);
                }
            }
            Err(error) => return Err(go_path_error("open", path, &error)),
        }
    }
}

fn copy_opened(src: &mut impl Read, dst: &std::fs::File, destination: &Path) -> Result<(), String> {
    let mut buf = [0_u8; 64 * 1024];
    loop {
        if let Some(error) = cancellation_error() {
            return Err(error);
        }
        let read = match src.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(go_path_error("read", destination, &error)),
        };
        write_all_interruptible(dst, destination, &buf[..read])?;
    }
}

fn write_all_interruptible(file: &std::fs::File, path: &Path, bytes: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let fd = file.as_raw_fd();
        let mut offset = 0;
        while offset < bytes.len() {
            if let Some(error) = cancellation_error() {
                return Err(error);
            }
            // Safety: `fd` is owned by `file`, borrowed for this call, and
            // `bytes` is a valid slice. A negative return is an errno, not a
            // count.
            let n =
                unsafe { libc::write(fd, bytes[offset..].as_ptr().cast(), bytes.len() - offset) };
            if n > 0 {
                offset += n as usize;
                continue;
            }
            if n == 0 {
                return Err(format!("write {}: empty write", path.display()));
            }
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted || is_again(&error) {
                wait_writable(fd, path)?;
                continue;
            }
            return Err(go_path_error("write", path, &error));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        use std::io::Write;
        let mut file = file;
        file.write_all(bytes)
            .map_err(|error| go_path_error("write", path, &error))
    }
}

#[cfg(unix)]
fn wait_writable(fd: i32, path: &Path) -> Result<(), String> {
    loop {
        if let Some(error) = cancellation_error() {
            return Err(error);
        }
        let mut fds = [libc::pollfd {
            fd,
            events: libc::POLLOUT,
            revents: 0,
        }];
        // Safety: `fds` is a one-element poll set for `fd`, which the caller
        // owns. The timeout is 25ms so a canceled context is observed promptly.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), 1, 25) };
        if rc > 0 {
            return Ok(());
        }
        if rc == 0 {
            continue;
        }
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(go_path_error("write", path, &error));
    }
}

#[cfg(unix)]
fn sleep_cancellable(total: Duration) -> Result<(), String> {
    let step = Duration::from_millis(2);
    let mut left = total;
    while !left.is_zero() {
        if let Some(error) = cancellation_error() {
            return Err(error);
        }
        let slice = left.min(step);
        std::thread::sleep(slice);
        left = left.saturating_sub(slice);
    }
    if let Some(error) = cancellation_error() {
        return Err(error);
    }
    Ok(())
}

fn cancellation_error() -> Option<String> {
    super::watch::active_cancellation_token()
        .and_then(|token| token.error().map(|error| error.to_string()))
}

/// `copyVideoStdout` / `copyCancellable`. Publication checks the deadline
/// before the first byte; a canceled copy closes the writer so a blocked
/// pipe returns instead of hanging until process exit.
fn publish_stdout(source: &Path) -> Result<(), String> {
    if let Some(error) = cancellation_error() {
        return Err(error);
    }
    let mut src =
        std::fs::File::open(source).map_err(|error| go_path_error("open", source, &error))?;
    #[cfg(unix)]
    {
        let _ = std::io::stdout().flush();
        copy_cancellable(&mut src, libc::STDOUT_FILENO, Path::new("-"))
    }
    #[cfg(not(unix))]
    {
        let stdout = Path::new("-");
        let mut out = std::io::stdout().lock();
        let mut buf = [0_u8; 64 * 1024];
        loop {
            if let Some(error) = cancellation_error() {
                return Err(error);
            }
            let read = src
                .read(&mut buf)
                .map_err(|error| go_path_error("read", stdout, &error))?;
            if read == 0 {
                return Ok(());
            }
            out.write_all(&buf[..read])
                .map_err(|error| go_path_error("write", stdout, &error))?;
        }
    }
}

#[cfg(unix)]
fn copy_cancellable(src: &mut impl Read, fd: i32, path: &Path) -> Result<(), String> {
    let prepared = prepare_stdout_writer(fd)?;
    let copied = copy_to_owned_fd(src, prepared.write_fd, path);
    let closed = prepared.finish();
    if let Some(error) = cancellation_error() {
        return Err(error);
    }
    copied.and(closed)
}

#[cfg(unix)]
struct PreparedStdout {
    write_fd: i32,
    owns_write_fd: bool,
    original: i32,
    restore_flags: Option<i32>,
}

#[cfg(unix)]
impl PreparedStdout {
    fn finish(mut self) -> Result<(), String> {
        let error = self.close();
        std::mem::forget(self);
        match error {
            Some(error) => Err(format!("close -: {}", go_syscall_error(&error))),
            None => Ok(()),
        }
    }

    fn close(&mut self) -> Option<std::io::Error> {
        let mut first = None;
        if self.owns_write_fd && self.write_fd >= 0 {
            // Safety: `write_fd` is the dup this writer owns, or -1 after close.
            if unsafe { libc::close(self.write_fd) } != 0 {
                first = Some(std::io::Error::last_os_error());
            }
            self.write_fd = -1;
        }
        if let Some(flags) = self.restore_flags.take() {
            if let Err(error) = set_status_flags(self.original, flags) {
                first.get_or_insert(error);
            }
        }
        if self.original >= 0 {
            // Safety: `original` is the caller-owned stdout descriptor, closed
            // once, matching `videoPipeWriter`'s release.
            if unsafe { libc::close(self.original) } != 0 {
                first.get_or_insert(std::io::Error::last_os_error());
            }
            self.original = -1;
        }
        first
    }
}

#[cfg(unix)]
impl Drop for PreparedStdout {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// `videoPipeWriter`. A pipe inherited from the shell can block outside a
/// poller. Dup shares status flags, so the copy writes a nonblocking
/// descriptor and restores the caller's mode before closing it.
#[cfg(unix)]
fn prepare_stdout_writer(fd: i32) -> Result<PreparedStdout, String> {
    let mode = match fd_mode(fd) {
        Ok(mode) => mode,
        Err(error) => {
            close_fd(fd);
            return Err(error);
        }
    };
    let kind = mode & libc::S_IFMT;
    if kind != libc::S_IFIFO && kind != libc::S_IFSOCK {
        return Ok(PreparedStdout {
            write_fd: fd,
            owns_write_fd: false,
            original: fd,
            restore_flags: None,
        });
    }
    let flags = match fcntl_getfl(fd) {
        Ok(flags) => flags,
        Err(error) => {
            close_fd(fd);
            return Err(error);
        }
    };
    // Safety: `fd` is open. `F_DUPFD_CLOEXEC` returns a new descriptor or -1.
    let dup = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if dup < 0 {
        let error = std::io::Error::last_os_error();
        close_fd(fd);
        return Err(format!("dup -: {}", go_syscall_error(&error)));
    }
    if let Err(error) = set_nonblock(dup, true) {
        close_fd(dup);
        close_fd(fd);
        return Err(error);
    }
    Ok(PreparedStdout {
        write_fd: dup,
        owns_write_fd: true,
        original: fd,
        restore_flags: (flags & libc::O_NONBLOCK == 0).then_some(flags),
    })
}

#[cfg(unix)]
fn copy_to_owned_fd(src: &mut impl Read, fd: i32, path: &Path) -> Result<(), String> {
    use std::os::unix::io::{FromRawFd, IntoRawFd};
    // Safety: `fd` stays owned by `PreparedStdout`, which closes it. This
    // wrapper only borrows it for the write.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let result = copy_opened(src, &file, path);
    let _ = file.into_raw_fd();
    result
}

#[cfg(unix)]
fn fd_mode(fd: i32) -> Result<libc::mode_t, String> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // Safety: `stat` is a valid out-parameter for `fd`.
    if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
        return Err(format!(
            "stat -: {}",
            go_syscall_error(&std::io::Error::last_os_error())
        ));
    }
    Ok(unsafe { stat.assume_init() }.st_mode)
}

#[cfg(unix)]
fn fcntl_getfl(fd: i32) -> Result<i32, String> {
    // Safety: `F_GETFL` ignores the argument and only reads descriptor flags.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(format!(
            "fcntl -: {}",
            go_syscall_error(&std::io::Error::last_os_error())
        ));
    }
    Ok(flags)
}

#[cfg(unix)]
fn set_nonblock(fd: i32, enabled: bool) -> Result<(), String> {
    let flags = fcntl_getfl(fd)?;
    let next = if enabled {
        flags | libc::O_NONBLOCK
    } else {
        flags & !libc::O_NONBLOCK
    };
    set_status_flags(fd, next).map_err(|error| format!("fcntl -: {}", go_syscall_error(&error)))
}

#[cfg(unix)]
fn set_status_flags(fd: i32, flags: i32) -> Result<(), std::io::Error> {
    // Safety: `F_SETFL` only replaces status flags on `fd`.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn close_fd(fd: i32) {
    // Safety: `fd` is an open descriptor the caller is abandoning.
    unsafe { libc::close(fd) };
}

fn is_not_found(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound
}

#[cfg(unix)]
fn is_again(error: &std::io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(code) if code == libc::EAGAIN || code == libc::EWOULDBLOCK
    )
}

fn go_path_error(op: &str, path: &Path, error: &std::io::Error) -> String {
    format!("{op} {}: {}", path.display(), go_syscall_error(error))
}

fn go_syscall_error(error: &std::io::Error) -> String {
    #[cfg(unix)]
    match error.raw_os_error() {
        Some(libc::ENOENT) => return "no such file or directory".to_owned(),
        Some(libc::EACCES) | Some(libc::EPERM) => return "permission denied".to_owned(),
        Some(libc::ELOOP) => return "too many levels of symbolic links".to_owned(),
        Some(libc::ENOTDIR) => return "not a directory".to_owned(),
        Some(libc::EISDIR) => return "is a directory".to_owned(),
        Some(libc::ENXIO) => return "no such device or address".to_owned(),
        Some(libc::EROFS) => return "read-only file system".to_owned(),
        Some(libc::ENAMETOOLONG) => return "file name too long".to_owned(),
        Some(libc::EINVAL) => return "invalid argument".to_owned(),
        Some(libc::EEXIST) => return "file exists".to_owned(),
        Some(libc::ENOTEMPTY) => return "directory not empty".to_owned(),
        Some(libc::ENOSPC) => return "no space left on device".to_owned(),
        Some(libc::EIO) => return "input/output error".to_owned(),
        Some(libc::EPIPE) => return "broken pipe".to_owned(),
        _ => {}
    }
    error.to_string()
}

fn mkdir_all_0755(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() || path == Path::new(".") || path == Path::new("/") {
        return Ok(());
    }
    match std::fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => return Ok(()),
        Ok(_) => return Err(format!("mkdir {}: not a directory", path.display())),
        Err(error) if !is_not_found(&error) => return Err(go_path_error("mkdir", path, &error)),
        Err(_) => {}
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            mkdir_all_0755(parent)?;
        }
    }
    #[cfg(unix)]
    {
        let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
            .map_err(|_| format!("mkdir {}: invalid path", path.display()))?;
        // Safety: `c_path` is a NUL-terminated path. mkdir does not retain it.
        let rc = unsafe { libc::mkdir(c_path.as_ptr(), 0o755) };
        if rc != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(go_path_error("mkdir", path, &error));
            }
        }
        Ok(())
    }
    #[cfg(not(unix))]
    std::fs::create_dir(path).map_err(|error| go_path_error("mkdir", path, &error))
}

struct HeldFrame {
    rgba: Arc<[u8]>,
    width: u32,
    height: u32,
    repeats: u32,
}

struct MeasuredVideoBoard {
    source: super::GifSourceBoard,
    width: f64,
    height: f64,
    moving: bool,
}

fn plan_video_scene(
    source: &mut super::GifSourceBoard,
    scale: f64,
) -> Result<d2_rs_export::VideoBoard, String> {
    source.options.scale = Some(scale);
    let (graph, result, labels, styles) = &source.source.layout;
    d2_rs_export::plan_video_board(
        graph,
        result,
        labels,
        styles,
        &source.options,
        source.sketch,
    )
    .map_err(|error| error.to_string())
}

fn measure_video_boards(
    input: &[u8],
    boards: &[Vec<String>],
) -> Result<Vec<MeasuredVideoBoard>, String> {
    let mut measured = Vec::with_capacity(boards.len());
    for (index, args) in boards.iter().enumerate() {
        let mut source = super::prepare_source_gif_board(input, args)?;
        let (graph, _, _, styles) = &source.source.layout;
        // Go's measurement and playback pass share the scene asset resolver.
        // Retain the loaded assets with the board for the delivery-size pass.
        super::raster_asset::load_into_options(
            &source.source_args,
            graph,
            styles,
            &mut source.options,
            Some(VIDEO_MAX_FRAME_PIXELS),
        )
        .map_err(|error| format!("video segment {index}: {error}"))?;
        let board = plan_video_scene(&mut source, 1.0)?;
        let (width, height) = board.view_size();
        if !(width > 0.0 && height > 0.0) {
            return Err(format!(
                "video canvas {width:.0}x{height:.0} exceeds the video export limits of {VIDEO_MAX_WIDTH}x{VIDEO_MAX_HEIGHT}; use --video-size=1920x1080 or reduce --scale"
            ));
        }
        measured.push(MeasuredVideoBoard {
            source,
            width,
            height,
            moving: board.moves_continuously(),
        });
    }
    Ok(measured)
}

fn measured_view_size(boards: &[MeasuredVideoBoard]) -> (f64, f64) {
    boards.iter().fold((0.0, 0.0), |(width, height), board| {
        (width.max(board.width), height.max(board.height))
    })
}

fn render_holds(
    input: &[u8],
    boards: &[Vec<String>],
    options: &VideoOptions,
) -> Result<PreparedFilm, String> {
    let holds = plan_static_repeats(boards.len(), options.interval_ms, options.duration)?;
    let measured = measure_video_boards(input, boards)?;
    if measured.iter().any(|board| board.moving) {
        return prepare_motion(options, measured);
    }
    let (view_w, view_h) = measured_view_size(&measured);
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
    for mut measured in measured {
        let matte = d2_rs_export::gif_board_matte(
            &measured.source.source.layout.0,
            &measured.source.options,
        );
        let mut board = plan_video_scene(&mut measured.source, framing.scale)?;
        let (width, height, rgba) = board.render_rgba().map_err(|error| error.to_string())?;
        rendered.push(Arc::<[u8]>::from(place_on_matte(
            width,
            height,
            &rgba,
            framing.canvas_w,
            framing.canvas_h,
            matte.board,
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
    Ok(PreparedFilm::Holds(sequence))
}

struct MotionFilm {
    boards: Vec<MotionBoard>,
    width: u32,
    height: u32,
    timeline: StaticTimeline,
}

struct MotionBoard {
    pose: Arc<[u8]>,
    moving: bool,
    live: Option<d2_rs_export::VideoBoard>,
    fill: [u8; 4],
}

impl MotionFilm {
    fn pose(&mut self, segment: usize, local_ns: u128) -> Result<Vec<u8>, String> {
        if !self.boards[segment].moving {
            return Ok(self.boards[segment].pose.to_vec());
        }
        let time = i64::try_from(local_ns)
            .map_err(|_| "video frame time exceeds the duration domain".to_string())?;
        let canvas_w = self.width;
        let canvas_h = self.height;
        let fill = self.boards[segment].fill;
        let live = self.boards[segment]
            .live
            .as_mut()
            .ok_or("video motion board is missing its scene")?;
        let (width, height, rgba) = live
            .render_rgba_at(time)
            .map_err(|error| error.to_string())?;
        Ok(place_on_matte(
            width, height, &rgba, canvas_w, canvas_h, fill,
        ))
    }
}

/// Paint-animated boards cannot hold frame 0. Stream each local-time sample.
fn prepare_motion(
    options: &VideoOptions,
    measured: Vec<MeasuredVideoBoard>,
) -> Result<PreparedFilm, String> {
    let moving: Vec<bool> = measured.iter().map(|board| board.moving).collect();
    let timeline = build_static_timeline(
        measured.len(),
        options.interval_ms,
        options.duration,
        &moving,
    )?;
    let (view_w, view_h) = measured_view_size(&measured);
    let framing = frame_canvas(view_w, view_h, options.authored_scale, options.size)?;
    let samples = static_sample_count(&timeline);
    let pixels = i64::from(framing.canvas_w) * i64::from(framing.canvas_h);
    if samples > 0 && pixels > VIDEO_MAX_TOTAL_PIXELS / samples {
        return Err(format!(
            "video canvas {}x{} over {samples} coded samples exceeds the {VIDEO_MAX_TOTAL_PIXELS} cumulative-pixel limit; reduce --video-size, --scale, or --video-duration",
            framing.canvas_w, framing.canvas_h
        ));
    }
    let mut rendered = Vec::with_capacity(measured.len());
    for MeasuredVideoBoard {
        mut source, moving, ..
    } in measured
    {
        let matte = d2_rs_export::gif_board_matte(&source.source.layout.0, &source.options);
        let mut board = plan_video_scene(&mut source, framing.scale)?;
        let (width, height, rgba) = board.render_rgba().map_err(|error| error.to_string())?;
        rendered.push(MotionBoard {
            pose: Arc::from(place_on_matte(
                width,
                height,
                &rgba,
                framing.canvas_w,
                framing.canvas_h,
                matte.board,
            )),
            moving,
            live: moving.then_some(board),
            fill: matte.board,
        });
    }
    Ok(PreparedFilm::Motion(MotionFilm {
        boards: rendered,
        width: framing.canvas_w,
        height: framing.canvas_h,
        timeline,
    }))
}

struct StaticTimeline {
    ends: Vec<u128>,
    period_ns: u128,
    duration_ns: u128,
    frames: u32,
    finish_on_last: bool,
    last_start: u128,
    /// Paint-animated boards sample one frame per tick. Empty means still.
    moving: Vec<bool>,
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
    let timeline = build_static_timeline(board_count, interval_ms, requested, &[])?;
    let mut repeats = Vec::new();
    let mut index = 0_u32;
    while index < timeline.frames {
        let (segment, count) = timeline.sample(index);
        let final_hold = index + count >= timeline.frames;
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

fn build_static_timeline(
    board_count: usize,
    interval_ms: u64,
    requested: Option<Duration>,
    moving: &[bool],
) -> Result<StaticTimeline, String> {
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
    Ok(StaticTimeline {
        ends,
        period_ns,
        duration_ns,
        frames,
        finish_on_last: explicit.is_none_or(|wanted| wanted == period_ns)
            && frame_instant_ns(frames - 1) < last_start,
        last_start,
        moving: moving_flags(board_count, moving),
    })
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
        if self.moving.get(segment).copied().unwrap_or(false) {
            return (segment, 1);
        }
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

    /// Nanoseconds from the board's segment start, including the last-frame snap.
    fn local_ns(&self, index: u32) -> u128 {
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
        let start = if segment == 0 {
            0
        } else {
            self.ends[segment - 1]
        };
        in_cycle.saturating_sub(start)
    }
}

fn moving_flags(board_count: usize, moving: &[bool]) -> Vec<bool> {
    let mut flags = vec![false; board_count];
    for (flag, slot) in moving.iter().zip(flags.iter_mut()) {
        *slot = *flag;
    }
    flags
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

fn place_on_matte(
    width: u32,
    height: u32,
    rgba: &[u8],
    canvas_w: u32,
    canvas_h: u32,
    fill: [u8; 4],
) -> Vec<u8> {
    let mut canvas = vec![0_u8; canvas_w as usize * canvas_h as usize * 4];
    for pixel in canvas.chunks_exact_mut(4) {
        pixel.copy_from_slice(&fill);
    }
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

enum PreparedFilm {
    Holds(Vec<HeldFrame>),
    Progress(ProgressFilm),
    Motion(MotionFilm),
}

struct ProgressFilm {
    boards: Vec<ProgressBoard>,
    width: u32,
    height: u32,
    line_h: u32,
    gaps: Vec<(u32, u32)>,
    timeline: StaticTimeline,
    steps: i32,
}

struct ProgressBoard {
    rgba: Arc<[u8]>,
    ink: [u8; 4],
    track: [u8; 4],
    live: Option<LiveProgress>,
}

struct LiveProgress {
    board: d2_rs_export::VideoBoard,
    matte: d2_rs_export::GifRasterMatte,
    framing: ProgressFraming,
}

#[derive(Clone, Copy)]
struct ProgressFraming {
    canvas_w: u32,
    canvas_h: u32,
    art_h: u32,
    line_h: u32,
    scale: f64,
    natural: bool,
}

const PROGRESS_GAP: u32 = 8;

/// Static `renderVideoFrames` progress overlay. Tweens, layer routes, and
/// captions are not on this path.
fn render_progress(
    input: &[u8],
    boards: &[Vec<String>],
    options: &VideoOptions,
) -> Result<ProgressFilm, String> {
    let mut timeline =
        build_static_timeline(boards.len(), options.interval_ms, options.duration, &[])?;
    let measured = measure_video_boards(input, boards)?;
    let (view_w, view_h) = measured_view_size(&measured);
    let framing = frame_progress_canvas(view_w, view_h, options.authored_scale, options.size)?;
    let moving: Vec<bool> = measured.iter().map(|board| board.moving).collect();
    if moving.iter().any(|flag| *flag) {
        timeline =
            build_static_timeline(boards.len(), options.interval_ms, options.duration, &moving)?;
    }
    let samples = static_sample_count(&timeline);
    let pixels = i64::from(framing.canvas_w) * i64::from(framing.canvas_h);
    if samples > 0 && pixels > VIDEO_MAX_TOTAL_PIXELS / samples {
        return Err(format!(
            "video canvas {}x{} over {samples} coded samples exceeds the {VIDEO_MAX_TOTAL_PIXELS} cumulative-pixel limit; reduce --video-size, --scale, or --video-duration",
            framing.canvas_w, framing.canvas_h
        ));
    }
    let steps = progress_steps(framing.canvas_w, framing.canvas_h, samples);
    if steps < 1 {
        return Err(format!(
            "video canvas {}x{} over {samples} coded samples exceeds the {VIDEO_MAX_TOTAL_PIXELS} cumulative-pixel limit; reduce --video-size, --scale, or --video-duration",
            framing.canvas_w, framing.canvas_h
        ));
    }
    let mut rendered = Vec::with_capacity(measured.len());
    for MeasuredVideoBoard {
        mut source, moving, ..
    } in measured
    {
        let matte = d2_rs_export::gif_board_matte(&source.source.layout.0, &source.options);
        let mut board = plan_video_scene(&mut source, framing.scale)?;
        let (width, height, rgba) = board.render_rgba().map_err(|error| error.to_string())?;
        if rgba.len() != width as usize * height as usize * 4 {
            return Err(format!(
                "video frame is {width}x{height} but has {} bytes",
                rgba.len()
            ));
        }
        let (ink, track) =
            d2_rs_export::progress_ink_with_color(matte.footer, options.progress_color);
        let live = if moving {
            Some(LiveProgress {
                board,
                matte,
                framing,
            })
        } else {
            None
        };
        rendered.push(ProgressBoard {
            rgba: Arc::from(compose_progress_board(
                width, height, &rgba, &framing, matte,
            )),
            ink,
            track,
            live,
        });
    }
    Ok(ProgressFilm {
        boards: rendered,
        width: framing.canvas_w,
        height: framing.canvas_h,
        line_h: framing.line_h,
        gaps: progress_gaps(&timeline, framing.canvas_w, framing.line_h),
        timeline,
        steps,
    })
}

fn static_sample_count(timeline: &StaticTimeline) -> i64 {
    let mut count = 0_i64;
    let mut index = 0_u32;
    while index < timeline.frames {
        let (_, repeats) = timeline.sample(index);
        count += 1;
        if index + repeats >= timeline.frames && repeats > 1 {
            count += 1;
        }
        index += repeats;
    }
    count
}

fn frame_progress_canvas(
    view_w: f64,
    view_h: f64,
    authored_scale: f64,
    requested: Option<(u32, u32)>,
) -> Result<ProgressFraming, String> {
    let natural = requested.is_none();
    let (scale, art_limit, line_h, canvas_w, canvas_h) = if let Some((width, height)) = requested {
        validate_size(width, height)?;
        let line_h = d2_rs_export::progress_line_height(width, height);
        let art_h = height - PROGRESS_GAP - line_h;
        (
            (f64::from(width) / view_w).min(f64::from(art_h) / view_h),
            art_h,
            line_h,
            width,
            height,
        )
    } else {
        (authored_scale, 0, 0, 0, 0)
    };
    if !(scale > 0.0) || scale.is_infinite() {
        return Err(format!("invalid video scale {scale}"));
    }
    let mut width = (view_w * scale).ceil();
    let mut height = (view_h * scale).ceil();
    if !natural {
        width = width.min(f64::from(canvas_w));
        height = height.min(f64::from(art_limit));
    }
    if !(width > 0.0 && height > 0.0)
        || width > f64::from(VIDEO_MAX_WIDTH)
        || height > f64::from(VIDEO_MAX_HEIGHT)
    {
        return Err(format!(
            "video canvas {width:.0}x{height:.0} exceeds the video export limits of {VIDEO_MAX_WIDTH}x{VIDEO_MAX_HEIGHT}; use --video-size=1920x1080 or reduce --scale"
        ));
    }
    if natural {
        let mut art_w = width as u32;
        let mut art_h = height as u32;
        art_w += art_w % 2;
        art_h += art_h % 2;
        art_w = art_w.max(VIDEO_MIN_SIDE);
        art_h = art_h.max(VIDEO_MIN_SIDE);
        let line_h = d2_rs_export::progress_line_height(art_w, art_h);
        let mut canvas_h = art_h + PROGRESS_GAP + line_h;
        canvas_h += canvas_h % 2;
        validate_size(art_w, canvas_h).map_err(|error| {
            format!("video canvas: {error}; use --video-size=1920x1080 or reduce --scale")
        })?;
        return Ok(ProgressFraming {
            canvas_w: art_w,
            canvas_h,
            art_h,
            line_h,
            scale,
            natural: true,
        });
    }
    Ok(ProgressFraming {
        canvas_w,
        canvas_h,
        art_h: art_limit,
        line_h,
        scale,
        natural: false,
    })
}

fn compose_progress_board(
    raster_w: u32,
    raster_h: u32,
    rgba: &[u8],
    framing: &ProgressFraming,
    matte: d2_rs_export::GifRasterMatte,
) -> Vec<u8> {
    let canvas_w = framing.canvas_w as usize;
    let canvas_h = framing.canvas_h as usize;
    let mut canvas = vec![0_u8; canvas_w * canvas_h * 4];
    for pixel in canvas.chunks_exact_mut(4) {
        pixel.copy_from_slice(&matte.board);
    }
    let copy_w = (raster_w as usize).min(canvas_w);
    let origin_x = (canvas_w - copy_w) / 2;
    let art_h = framing.art_h as usize;
    let origin_y = if framing.natural {
        art_h.saturating_sub(raster_h as usize) / 2
    } else {
        let centered = canvas_h.saturating_sub(raster_h as usize) / 2;
        centered.min(art_h.saturating_sub(raster_h as usize))
    };
    let rows = raster_h as usize;
    for y in 0..rows {
        let dst_y = origin_y + y;
        if dst_y >= art_h || dst_y >= canvas_h {
            break;
        }
        let src = y * raster_w as usize * 4;
        let dst = (dst_y * canvas_w + origin_x) * 4;
        canvas[dst..dst + copy_w * 4].copy_from_slice(&rgba[src..src + copy_w * 4]);
    }
    if matte.footer != matte.board {
        for y in art_h..canvas_h {
            for x in 0..canvas_w {
                let index = (y * canvas_w + x) * 4;
                canvas[index..index + 4].copy_from_slice(&matte.footer);
            }
        }
    }
    canvas
}

fn progress_steps(width: u32, height: u32, samples: i64) -> i32 {
    let pixels = i64::from(width) * i64::from(height);
    if pixels <= 0 {
        return 0;
    }
    let max_samples = VIDEO_MAX_TOTAL_PIXELS / pixels;
    let steps = max_samples - samples + 1;
    if steps < 1 {
        return 0;
    }
    i32::try_from(steps.min(i64::from(width))).unwrap_or(i32::MAX)
}

fn progress_tick_x(elapsed: i64, total: i64, width: u32) -> u32 {
    if width < 2 || total <= 0 || elapsed <= 0 {
        return 0;
    }
    if elapsed >= total {
        return width;
    }
    let x = (elapsed as f64 / total as f64 * f64::from(width)).round();
    if x >= f64::from(width) {
        return width - 1;
    }
    (x as u32).max(1)
}

fn append_board_gap(gaps: &mut Vec<(u32, u32)>, width: u32, line_height: u32, center: u32) {
    let gap = (line_height.min(4) as i32) + 2;
    let left = center as i32 - gap / 2;
    let previous_end = gaps.last().map(|(_, right)| *right).unwrap_or(0) as i32;
    if line_height == 0
        || left - previous_end < gap
        || i32::try_from(width).unwrap_or(i32::MAX) - left < 2 * gap
        || left < 0
    {
        return;
    }
    gaps.push((left as u32, (left + gap) as u32));
}

fn progress_gaps(timeline: &StaticTimeline, width: u32, line_h: u32) -> Vec<(u32, u32)> {
    if timeline.ends.len() <= 1 || width < 2 || line_h == 0 {
        return Vec::new();
    }
    let mut gaps = Vec::new();
    let mut previous = -1_i32;
    let mut index = 0_u32;
    while index < timeline.frames {
        let (segment, repeats) = timeline.sample(index);
        if index > 0 && segment as i32 != previous {
            let center = progress_tick_x(i64::from(index), i64::from(timeline.frames), width);
            append_board_gap(&mut gaps, width, line_h, center);
        }
        previous = segment as i32;
        index += repeats;
    }
    gaps
}

fn animation_progress_width(width: u32, elapsed: u32, total: u32, last: bool) -> u32 {
    if last || total == 0 {
        return width;
    }
    u32::try_from(u64::from(width) * u64::from(elapsed) / u64::from(total)).unwrap_or(width)
}

fn video_progress_run(tick: u32, total: u32, steps: i32) -> u32 {
    if total == 0 || steps <= 0 {
        return 1;
    }
    if tick + 1 == total {
        return 1;
    }
    let steps = i64::from(steps);
    let tick = i64::from(tick);
    let total = i64::from(total);
    let step = steps * tick / total;
    let next = ((step + 1) * total + steps - 1) / steps;
    let end = next.min(total - 1);
    u32::try_from(end - tick).unwrap_or(1).max(1)
}

fn paint_progress_line(
    canvas: &mut [u8],
    width: u32,
    height: u32,
    line_h: u32,
    extent: u32,
    ink: [u8; 4],
    track: [u8; 4],
    gaps: &[(u32, u32)],
) {
    if line_h == 0 || height < line_h {
        return;
    }
    let line_top = height - line_h;
    for y in line_top..height {
        for x in 0..width {
            if gaps.iter().any(|&(left, right)| x >= left && x < right) {
                continue;
            }
            let color = if x < extent { ink } else { track };
            let index = (y * width + x) as usize * 4;
            canvas[index..index + 4].copy_from_slice(&color);
        }
    }
}

fn refresh_progress_pose(
    film: &mut ProgressFilm,
    segment: usize,
    index: u32,
) -> Result<(), String> {
    if film.boards[segment].live.is_none() {
        return Ok(());
    }
    let local = film.timeline.local_ns(index);
    let time = i64::try_from(local)
        .map_err(|_| "video frame time exceeds the duration domain".to_string())?;
    let composed = {
        let live = film.boards[segment]
            .live
            .as_mut()
            .ok_or("video motion board is missing its scene")?;
        let (width, height, rgba) = live
            .board
            .render_rgba_at(time)
            .map_err(|error| error.to_string())?;
        compose_progress_board(width, height, &rgba, &live.framing, live.matte)
    };
    film.boards[segment].rgba = Arc::from(composed);
    Ok(())
}

fn for_each_progress_frame(
    film: &mut ProgressFilm,
    mut emit: impl FnMut(u32, u32, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let mut scratch = Vec::new();
    let mut written = 0_u32;
    let mut index = 0_u32;
    while index < film.timeline.frames {
        let (segment, repeat) = film.timeline.sample(index);
        refresh_progress_pose(film, segment, index)?;
        let board = &film.boards[segment];
        let stop = index + repeat;
        let mut cursor = index;
        while cursor < stop {
            let run =
                video_progress_run(cursor, film.timeline.frames, film.steps).min(stop - cursor);
            if run == 0 {
                return Err("video progress produced an empty frame".into());
            }
            scratch.clear();
            scratch.extend_from_slice(&board.rgba);
            let extent = animation_progress_width(
                film.width,
                cursor,
                film.timeline.frames,
                cursor + 1 == film.timeline.frames,
            );
            paint_progress_line(
                &mut scratch,
                film.width,
                film.height,
                film.line_h,
                extent,
                board.ink,
                board.track,
                &film.gaps,
            );
            emit(written, run, &scratch)?;
            written += run;
            cursor += run;
        }
        index += repeat;
    }
    if written == 0 || written != film.timeline.frames {
        return Err("video renderer produced no frames".into());
    }
    Ok(())
}

fn encode_progress(
    ffmpeg: &Path,
    path: &Path,
    format: ExportFormat,
    encoder: &str,
    crf: i32,
    film: &mut ProgressFilm,
    preview: &mut Option<WatchPreview>,
) -> Result<(), String> {
    let mut child = Command::new(ffmpeg)
        .args(encoder_args(format, encoder, crf, path))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("start FFmpeg: {error}"))?;
    let mut stdin = child.stdin.take().ok_or("FFmpeg stdin was not piped")?;
    let write_result = (|| -> std::io::Result<()> {
        let width = film.width;
        let height = film.height;
        stdin.write_all(&track_header(width, height))?;
        let mut last_hold = 0_u32;
        for_each_progress_frame(film, |tick, repeats, rgba| {
            if repeats == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
                return Err(format!("invalid video frame or repeat count {repeats}"));
            }
            observe_preview(preview, width, height, rgba)?;
            stdin
                .write_all(&block_header(tick, repeats, width * height * 4))
                .map_err(|error| error.to_string())?;
            stdin.write_all(rgba).map_err(|error| error.to_string())?;
            last_hold = repeats;
            Ok(())
        })
        .map_err(std::io::Error::other)?;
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

fn encode_motion(
    ffmpeg: &Path,
    path: &Path,
    format: ExportFormat,
    encoder: &str,
    crf: i32,
    film: &mut MotionFilm,
    preview: &mut Option<WatchPreview>,
) -> Result<(), String> {
    let mut child = Command::new(ffmpeg)
        .args(encoder_args(format, encoder, crf, path))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("start FFmpeg: {error}"))?;
    let mut stdin = child.stdin.take().ok_or("FFmpeg stdin was not piped")?;
    let write_result = (|| -> std::io::Result<()> {
        stdin.write_all(&track_header(film.width, film.height))?;
        let bytes = film.width * film.height * 4;
        let mut index = 0_u32;
        let mut tick = 0_u32;
        let mut last_hold = 0_u32;
        while index < film.timeline.frames {
            let (segment, repeats) = film.timeline.sample(index);
            if repeats == 0 || !film.width.is_multiple_of(2) || !film.height.is_multiple_of(2) {
                return Err(std::io::Error::other(format!(
                    "invalid video frame or repeat count {repeats}"
                )));
            }
            let local = film.timeline.local_ns(index);
            let rgba = film.pose(segment, local).map_err(std::io::Error::other)?;
            observe_preview(preview, film.width, film.height, &rgba)
                .map_err(std::io::Error::other)?;
            if index + repeats >= film.timeline.frames && repeats > 1 {
                stdin.write_all(&block_header(tick, repeats - 1, bytes))?;
                stdin.write_all(&rgba)?;
                tick += repeats - 1;
                stdin.write_all(&block_header(tick, 1, bytes))?;
                stdin.write_all(&rgba)?;
                tick += 1;
                last_hold = 1;
            } else {
                stdin.write_all(&block_header(tick, repeats, bytes))?;
                stdin.write_all(&rgba)?;
                tick += repeats;
                last_hold = repeats;
            }
            index += repeats;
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        info.is_file() && info.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        info.is_file()
    }
}

pub(crate) fn missing_ffmpeg_error(format: ExportFormat, err: &str) -> String {
    let encoder = encoder_name(format).unwrap_or("libx264");
    // Go formats the exportExtension, which keeps its leading dot.
    let label = match format {
        ExportFormat::Webm => ".webm",
        _ => ".mp4",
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
    fn continuous_motion_samples_every_tick() {
        let timeline =
            build_static_timeline(1, 1000, Some(Duration::from_millis(300)), &[true]).unwrap();
        assert_eq!(timeline.frames, 18);
        let mut index = 0;
        let mut count = 0;
        while index < timeline.frames {
            let (segment, repeat) = timeline.sample(index);
            assert_eq!((segment, repeat), (0, 1));
            assert_eq!(timeline.local_ns(index), frame_instant_ns(index));
            index += repeat;
            count += 1;
        }
        assert_eq!(count, 18);
        assert_eq!(
            plan_static_repeats(1, 1000, Some(Duration::from_millis(300))).unwrap(),
            vec![(0, 17), (0, 1)]
        );
        let moving =
            build_static_timeline(2, 1000, Some(Duration::from_millis(300)), &[true, false])
                .unwrap();
        let still = build_static_timeline(2, 1000, Some(Duration::from_millis(300)), &[]).unwrap();
        assert_eq!(moving.frames, still.frames);
        let mut index = 0;
        while index < moving.frames {
            let (segment, repeat) = moving.sample(index);
            let (still_segment, still_repeat) = still.sample(index);
            assert_eq!(segment, still_segment);
            if segment == 0 {
                assert_eq!(repeat, 1);
            } else {
                assert_eq!(repeat, still_repeat);
            }
            index += repeat;
        }
    }

    #[test]
    fn pulse_takes_the_motion_path() {
        let film = super::render_holds(
            b"x: {style.animated: true}\n",
            &[Vec::new()],
            &super::VideoOptions {
                size: None,
                quality: "high".into(),
                duration: None,
                interval_ms: 1000,
                authored_scale: 1.0,
                progress: false,
                progress_color: None,
                watch_preview: false,
            },
        )
        .unwrap();
        assert!(
            matches!(film, super::PreparedFilm::Motion(_)),
            "pulse held frame 0"
        );
    }

    #[test]
    fn still_video_paints_a_relative_image_asset() {
        let icon = tempfile_in(&std::env::temp_dir()).unwrap();
        std::fs::write(
            &icon,
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="40" height="40" fill="#ad14e1"/></svg>"##,
        )
        .unwrap();
        let source = format!(
            "photo: {{shape: image; label: \"\"; width: 40; height: 40; icon: \"{}\"}}",
            icon.file_name().unwrap().to_string_lossy()
        );
        let args = super::super::source_path_args(icon.to_str().unwrap());
        let film = render_holds(
            source.as_bytes(),
            &[args],
            &VideoOptions {
                size: None,
                quality: "high".into(),
                duration: Some(Duration::from_millis(1)),
                interval_ms: 1000,
                authored_scale: 1.0,
                progress: false,
                progress_color: None,
                watch_preview: false,
            },
        );
        std::fs::remove_file(icon).unwrap();
        let PreparedFilm::Holds(frames) = film.unwrap() else {
            panic!("a stationary image must use the held-frame path");
        };
        let frame = &frames[0];
        let center = ((frame.height / 2) * frame.width + (frame.width / 2)) as usize * 4;
        assert_eq!(&frame.rgba[center..center + 4], &[0xad, 0x14, 0xe1, 0xff]);
    }

    #[test]
    fn still_video_extends_opaque_board_fill_into_letterbox() {
        let film = render_holds(
            b"style.fill: \"#214365\"\na\n",
            &[Vec::new()],
            &VideoOptions {
                size: Some((320, 180)),
                quality: "high".into(),
                duration: None,
                interval_ms: 1000,
                authored_scale: 1.0,
                progress: false,
                progress_color: None,
                watch_preview: false,
            },
        )
        .unwrap();
        let PreparedFilm::Holds(frames) = film else {
            panic!("still board took the motion path");
        };
        assert_eq!(&frames[0].rgba[..4], &[0x21, 0x43, 0x65, 0xff]);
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
        let super::PreparedFilm::Holds(frames) = super::render_holds(
            b"a -> b\n",
            &[Vec::new()],
            &super::VideoOptions {
                size: Some((320, 180)),
                quality: "high".into(),
                duration: None,
                interval_ms: 1000,
                authored_scale: 1.0,
                progress: false,
                progress_color: None,
                watch_preview: false,
            },
        )
        .unwrap() else {
            panic!("still board took the motion path");
        };
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].width, 320);
        assert_eq!(frames[0].height, 180);
        assert_eq!(frames[0].repeats, 59);
        assert_eq!(frames[1].repeats, 1);
        assert_eq!(frames[0].rgba.len(), 320 * 180 * 4);
        assert!(frames[0].rgba.iter().any(|byte| *byte != 255));
    }

    #[test]
    fn configured_interval_paints_a_progress_footer() {
        let mut film = super::render_progress(
            b"a -> b\n",
            &[Vec::new()],
            &super::VideoOptions {
                size: None,
                quality: "high".into(),
                duration: None,
                interval_ms: 200,
                authored_scale: 1.0,
                progress: true,
                progress_color: None,
                watch_preview: false,
            },
        )
        .unwrap();
        let super::PreparedFilm::Holds(still) = super::render_holds(
            b"a -> b\n",
            &[Vec::new()],
            &super::VideoOptions {
                size: None,
                quality: "high".into(),
                duration: None,
                interval_ms: 1000,
                authored_scale: 1.0,
                progress: false,
                progress_color: None,
                watch_preview: false,
            },
        )
        .unwrap() else {
            panic!("still board took the motion path");
        };
        assert_eq!(film.width, still[0].width);
        assert!(film.height >= still[0].height + 10);
        assert!(film.height.is_multiple_of(2));
        let mut first = Vec::new();
        let mut last = Vec::new();
        let mut last_repeats = 0_u32;
        let mut ticks = 0_u32;
        super::for_each_progress_frame(&mut film, |_, repeats, rgba| {
            if first.is_empty() {
                first = rgba.to_vec();
            }
            last = rgba.to_vec();
            last_repeats = repeats;
            ticks += repeats;
            Ok(())
        })
        .unwrap();
        assert_eq!(ticks, film.timeline.frames);
        assert_eq!(last_repeats, 1);
        let width = film.width as usize;
        let art_h = still[0].height as usize;
        for y in 0..art_h {
            let start = y * width * 4;
            assert_eq!(
                &first[start..start + width * 4],
                &still[0].rgba[start..start + width * 4],
                "progress artwork shifted at row {y}"
            );
        }
        let footer = {
            let index = art_h * width * 4;
            [
                first[index],
                first[index + 1],
                first[index + 2],
                first[index + 3],
            ]
        };
        let (ink, track) = d2_rs_export::progress_ink(footer);
        let line = (film.height as usize - 1) * width * 4;
        assert_eq!(&first[line..line + 4], &track);
        assert_eq!(&last[line..line + 4], &ink);
        assert_ne!(ink, track);
    }

    #[test]
    fn progress_color_override_replaces_inverse_contrast_ink() {
        // animationProgressInk: an explicit paint replaces inverse contrast.
        // The track still blends the footer with inverse contrast.
        let film = super::render_progress(
            b"x\n",
            &[Vec::new()],
            &super::VideoOptions {
                size: None,
                quality: "high".into(),
                duration: None,
                interval_ms: 1000,
                authored_scale: 1.0,
                progress: true,
                progress_color: Some([255, 0, 255]),
                watch_preview: false,
            },
        )
        .unwrap();
        assert_eq!(film.boards[0].ink, [255, 0, 255, 255]);
        assert_ne!(film.boards[0].track[..3], [255, 0, 255]);
    }

    #[test]
    fn watch_preview_svg_uses_the_first_frame_and_the_cli_scale() {
        // d2cli/watch_test.go TestVideoWatchPreviewUsesFirstFrame.
        let mut rgba = vec![0_u8; 4 * 2 * 4];
        rgba[..4].copy_from_slice(&[50, 40, 30, 255]);
        let svg = super::watch_preview_svg(4, 2, &rgba, Some(2.0)).unwrap();
        let text = String::from_utf8(svg).unwrap();
        let prefix = r#"<svg xmlns="http://www.w3.org/2000/svg"><svg class="d2-svg" width="2" height="1" viewBox="0 0 4 2"><image width="4" height="2" href="data:image/png;base64,"#;
        assert!(text.starts_with(prefix), "{text}");
        assert!(text.ends_with(r#""/></svg></svg>"#));
        let encoded = text
            .trim_start_matches(prefix)
            .trim_end_matches(r#""/></svg></svg>"#);
        let png = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (4, 2));
        assert_eq!(&pixels[..3], &[50, 40, 30]);

        let unscaled =
            String::from_utf8(super::watch_preview_svg(4, 2, &rgba, None).unwrap()).unwrap();
        assert!(unscaled.contains(r#"width="4" height="2" viewBox="0 0 4 2""#));
    }

    #[test]
    fn watch_preview_export_returns_the_first_emitted_frame() {
        if let Err(missing) = super::look_path("ffmpeg") {
            // Without FFmpeg the export stops at Go's LookPath error, with the
            // dotted extension (video_encoder.go writeVideoWithStatus).
            let error = super::export(
                b"a -> b\n",
                &[Vec::new()],
                ExportFormat::Mp4,
                &plain_options(),
                &std::env::temp_dir().join("d2-rs-video-preview-missing.mp4"),
            )
            .unwrap_err();
            assert_eq!(
                error,
                format!(".mp4 export requires FFmpeg 5.1 or newer with libx264 on PATH: {missing}")
            );
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "d2-rs-video-preview-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("board.mp4");
        let options = super::VideoOptions {
            size: Some((96, 64)),
            quality: "low".into(),
            duration: Some(Duration::from_millis(50)),
            interval_ms: 1000,
            authored_scale: 1.0,
            progress: false,
            progress_color: None,
            watch_preview: false,
        };
        let super::PreparedFilm::Holds(frames) =
            super::render_holds(b"a -> b\n", &[Vec::new()], &options).unwrap()
        else {
            panic!("still board took the motion path");
        };
        let expected =
            super::watch_preview_svg(frames[0].width, frames[0].height, &frames[0].rgba, None)
                .unwrap();
        assert!(expected.windows(4).any(|window| window == b"<svg"));
        let quiet = super::export(
            b"a -> b\n",
            &[Vec::new()],
            ExportFormat::Mp4,
            &options,
            &output,
        )
        .unwrap();
        assert!(quiet.is_empty());
        assert!(std::fs::metadata(&output).unwrap().len() > 32);
        let mut preview_options = options;
        preview_options.watch_preview = true;
        let preview = super::export(
            b"a -> b\n",
            &[Vec::new()],
            ExportFormat::Mp4,
            &preview_options,
            &output,
        )
        .unwrap();
        assert_eq!(preview, expected);

        let mut progress_options = preview_options;
        progress_options.progress = true;
        progress_options.interval_ms = 200;
        let mut film =
            super::render_progress(b"a -> b\n", &[Vec::new()], &progress_options).unwrap();
        let mut first = Vec::new();
        super::for_each_progress_frame(&mut film, |_, _, rgba| {
            if first.is_empty() {
                first = rgba.to_vec();
            }
            Ok(())
        })
        .unwrap();
        let expected = super::watch_preview_svg(film.width, film.height, &first, None).unwrap();
        assert_ne!(first.as_slice(), frames[0].rgba.as_ref());
        let preview = super::export(
            b"a -> b\n",
            &[Vec::new()],
            ExportFormat::Mp4,
            &progress_options,
            &output,
        )
        .unwrap();
        assert_eq!(preview, expected);

        let input = dir.join("in.d2");
        std::fs::write(&input, b"a -> b\n").unwrap();
        let cli_output = dir.join("cli.mp4");
        let cli = super::super::run_document(&[
            input.to_string_lossy().into_owned(),
            cli_output.to_string_lossy().into_owned(),
            "--watch-preview=".into(),
            "--layout=dagre".into(),
            "--video-size=96x64".into(),
            "--video-quality=low".into(),
            "--video-duration=50ms".into(),
        ])
        .unwrap();
        assert!(
            cli.starts_with(b"<svg xmlns=\"http://www.w3.org/2000/svg\"><svg class=\"d2-svg\"")
        );
        assert!(
            cli.windows(b"viewBox=\"0 0 ".len())
                .any(|window| window == b"viewBox=\"0 0 ")
        );
        assert!(std::fs::metadata(&cli_output).unwrap().len() > 32);

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn plain_options() -> super::VideoOptions {
        super::VideoOptions {
            size: None,
            quality: "high".into(),
            duration: None,
            interval_ms: 1000,
            authored_scale: 1.0,
            progress: false,
            progress_color: None,
            watch_preview: false,
        }
    }

    #[cfg(unix)]
    struct CaseDir(std::path::PathBuf);

    #[cfg(unix)]
    impl CaseDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "d2-rs-video-{name}-{}-{}",
                std::process::id(),
                super::unique_suffix()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    #[cfg(unix)]
    impl Drop for CaseDir {
        fn drop(&mut self) {
            fn relax(path: &std::path::Path) {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
                let Ok(entries) = std::fs::read_dir(path) else {
                    return;
                };
                for entry in entries.flatten() {
                    relax(&entry.path());
                }
            }
            relax(&self.0);
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    fn unix_mode(path: &std::path::Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    fn make_fifo(path: &std::path::Path) {
        let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
    }

    #[cfg(unix)]
    fn assert_fifo(path: &std::path::Path) {
        use std::os::unix::fs::FileTypeExt;
        assert!(
            std::fs::symlink_metadata(path)
                .unwrap()
                .file_type()
                .is_fifo(),
            "FIFO replaced at {}",
            path.display()
        );
    }

    #[cfg(unix)]
    fn names_in(dir: &std::path::Path) -> Vec<String> {
        let mut names = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    /// video_encoder_test.go TestVideoWriteDestinations, the checks that must
    /// fail before a frame is drawn. An invalid source would compile-fail if
    /// render ran first.
    #[test]
    fn unusable_video_destination_is_rejected_before_render() {
        let dir = std::env::temp_dir().join(format!(
            "d2-rs-video-reject-{}-{}",
            std::process::id(),
            super::unique_suffix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let error = super::export(
            b"x: {\n",
            &[Vec::new()],
            ExportFormat::Mp4,
            &plain_options(),
            &dir,
        )
        .unwrap_err();
        // writeVideoWithStatus looks FFmpeg up before it checks the
        // destination, so a host without FFmpeg reports that first.
        let expected = match super::look_path("ffmpeg") {
            Ok(_) => format!("output path {} is a directory", dir.display()),
            Err(missing) => super::missing_ffmpeg_error(ExportFormat::Mp4, &missing),
        };
        assert_eq!(error, expected);
        let _ = std::fs::remove_dir_all(&dir);

        #[cfg(unix)]
        {
            if super::look_path("ffmpeg").is_err() {
                return;
            }
            let case = CaseDir::new("loop");
            let link_a = case.path().join("a.mp4");
            let link_b = case.path().join("b.mp4");
            std::os::unix::fs::symlink(&link_b, &link_a).unwrap();
            std::os::unix::fs::symlink(&link_a, &link_b).unwrap();
            let error = super::export(
                b"x: {\n",
                &[Vec::new()],
                ExportFormat::Mp4,
                &plain_options(),
                &link_a,
            )
            .unwrap_err();
            assert!(
                error.contains("too many levels of symbolic links"),
                "render ran or the loop was not rejected: {error}"
            );
        }
    }

    /// video_encoder_test.go TestVideoWriteDestinations and
    /// video_encoder_unix_test.go TestStagedOutputPreservesFIFOCreatedDuringRender,
    /// without FFmpeg: stage, write the payload, publish.
    #[cfg(unix)]
    #[test]
    fn staged_video_output_matches_go_destinations() {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};
        let case = CaseDir::new("dest");
        let payload = b"encoded-video-payload";

        let nested = case.path().join("nested/movie.mp4");
        let staged = super::stage_output(&nested, false).unwrap();
        assert!(staged.atomic);
        let staged_path = staged.path.clone();
        std::fs::write(&staged.path, payload).unwrap();
        super::publish(&staged, &nested).unwrap();
        drop(staged);
        assert_eq!(std::fs::read(&nested).unwrap(), payload);
        assert!(!staged_path.exists());
        assert_eq!(unix_mode(&nested), 0o600);
        assert_eq!(names_in(&case.path().join("nested")), ["movie.mp4"]);

        let existing = case.path().join("existing.mp4");
        std::fs::write(&existing, b"previous").unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o640)).unwrap();
        let staged = super::stage_output(&existing, false).unwrap();
        assert!(staged.atomic);
        let staged_path = staged.path.clone();
        std::fs::write(&staged.path, payload).unwrap();
        super::publish(&staged, &existing).unwrap();
        drop(staged);
        assert_eq!(std::fs::read(&existing).unwrap(), payload);
        assert_eq!(unix_mode(&existing), 0o640);
        assert!(!staged_path.exists());

        let target = case.path().join("created.mp4");
        let link = case.path().join("dangling.mp4");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let staged = super::stage_output(&link, false).unwrap();
        assert!(!staged.atomic);
        std::fs::write(&staged.path, payload).unwrap();
        super::publish(&staged, &link).unwrap();
        drop(staged);
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&target).unwrap(), payload);

        let real = case.path().join("real.mp4");
        std::fs::write(&real, b"old").unwrap();
        let alias = case.path().join("alias.mp4");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let staged = super::stage_output(&alias, false).unwrap();
        assert!(!staged.atomic);
        std::fs::write(&staged.path, payload).unwrap();
        super::publish(&staged, &alias).unwrap();
        drop(staged);
        assert!(
            std::fs::symlink_metadata(&alias)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&real).unwrap(), payload);

        let linked_dir = case.path().join("linked-dir");
        std::fs::create_dir(&linked_dir).unwrap();
        let dir_link = case.path().join("dir-link");
        std::os::unix::fs::symlink(&linked_dir, &dir_link).unwrap();
        let error = super::stage_output(&dir_link, false)
            .err()
            .expect("stage succeeded");
        assert_eq!(
            error,
            format!("output path {} is a directory", dir_link.display())
        );

        let loop_a = case.path().join("loop-a");
        let loop_b = case.path().join("loop-b");
        std::os::unix::fs::symlink(&loop_b, &loop_a).unwrap();
        std::os::unix::fs::symlink(&loop_a, &loop_b).unwrap();
        let error = super::stage_output(&loop_a, false)
            .err()
            .expect("stage succeeded");
        assert!(
            error.contains("too many levels of symbolic links"),
            "{error}"
        );

        assert_eq!(
            super::stage_output(std::path::Path::new(""), false)
                .err()
                .expect("stage succeeded"),
            "open : no such file or directory"
        );

        let missing = case.path().join("new-dir");
        let trailing = std::path::PathBuf::from(format!("{}/", missing.display()));
        let error = super::stage_output(&trailing, false)
            .err()
            .expect("stage succeeded");
        assert_eq!(
            error,
            format!("output path {} is a directory", trailing.display())
        );
        assert!(!missing.exists());

        let discard = case.path().join("discard.mp4");
        std::os::unix::fs::symlink("/dev/null", &discard).unwrap();
        let staged = super::stage_output(&discard, false).unwrap();
        assert!(!staged.atomic);
        std::fs::write(&staged.path, payload).unwrap();
        super::publish(&staged, &discard).unwrap();
        drop(staged);
        assert!(
            std::fs::symlink_metadata(&discard)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(
            std::fs::symlink_metadata("/dev/null")
                .unwrap()
                .file_type()
                .is_char_device()
        );

        let devnull = std::path::Path::new("/dev/null");
        let staged = super::stage_output(devnull, false).unwrap();
        assert!(!staged.atomic);
        std::fs::write(&staged.path, payload).unwrap();
        super::publish(&staged, devnull).unwrap();
        drop(staged);
        assert!(
            std::fs::symlink_metadata(devnull)
                .unwrap()
                .file_type()
                .is_char_device()
        );

        let became = case.path().join("became-dir");
        let staged = super::stage_output(&became, false).unwrap();
        assert!(staged.atomic);
        std::fs::write(&staged.path, b"nope").unwrap();
        std::fs::create_dir(&became).unwrap();
        let error = super::publish(&staged, &became).unwrap_err();
        assert_eq!(
            error,
            format!("output path {} is a directory", became.display())
        );
        assert!(became.is_dir());
        drop(staged);

        let swapped = case.path().join("target.mp4");
        let staged = super::stage_output(&swapped, false).unwrap();
        assert!(staged.atomic);
        let staged_path = staged.path.clone();
        std::fs::write(&staged.path, b"swapped-to-fifo").unwrap();
        make_fifo(&swapped);
        let fifo = swapped.clone();
        let reader = std::thread::spawn(move || {
            let mut file = std::fs::File::open(&fifo).unwrap();
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut buf).unwrap();
            buf
        });
        super::publish(&staged, &swapped).unwrap();
        drop(staged);
        assert_eq!(reader.join().unwrap(), b"swapped-to-fifo");
        assert_fifo(&swapped);
        assert!(!staged_path.exists());
        assert!(names_in(case.path()).contains(&"target.mp4".to_owned()));
    }

    /// video_encoder_unix_test.go TestCopyStagedFileToUnreadFIFOCanceled and
    /// TestCopyStagedFileToBlockedFIFOCanceled. A reader that attaches during
    /// the ENXIO retry still receives the payload.
    #[cfg(unix)]
    #[test]
    fn staged_video_copy_honors_fifo_cancellation() {
        let case = CaseDir::new("fifo-cancel");
        let source = case.path().join("staged.mp4");
        std::fs::write(&source, b"unread-fifo-payload").unwrap();
        let unread = case.path().join("unread.mp4");
        make_fifo(&unread);

        let token = d2_rs_core::CancellationToken::new();
        let expirer = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            expirer.expire();
        });
        let _guard = super::super::watch::track_cancellation(token);
        let start = std::time::Instant::now();
        let status = super::copy_staged_status(&source, &unread);
        let elapsed = start.elapsed();
        drop(_guard);
        assert!(
            matches!(
                status,
                super::CopyStatus::Failed { opened: false, ref error }
                    if error == "context deadline exceeded"
            ),
            "{status:?}"
        );
        assert!(elapsed < std::time::Duration::from_secs(5), "{elapsed:?}");
        assert_fifo(&unread);

        let blocked_source = case.path().join("blocked-src.mp4");
        std::fs::write(&blocked_source, vec![0_u8; 8 << 20]).unwrap();
        let blocked = case.path().join("blocked.mp4");
        make_fifo(&blocked);
        let c_path = std::ffi::CString::new(blocked.as_os_str().as_encoded_bytes()).unwrap();
        let reader = unsafe { libc::open(c_path.as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK) };
        assert!(reader >= 0, "{}", std::io::Error::last_os_error());
        let token = d2_rs_core::CancellationToken::new();
        let expirer = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            expirer.expire();
        });
        let _guard = super::super::watch::track_cancellation(token);
        let start = std::time::Instant::now();
        let status = super::copy_staged_status(&blocked_source, &blocked);
        let elapsed = start.elapsed();
        drop(_guard);
        unsafe { libc::close(reader) };
        assert!(
            matches!(
                status,
                super::CopyStatus::Failed { opened: true, ref error }
                    if error == "context deadline exceeded"
            ),
            "{status:?}"
        );
        assert!(elapsed < std::time::Duration::from_secs(5), "{elapsed:?}");
        assert_fifo(&blocked);

        let late_source = case.path().join("late-src.mp4");
        std::fs::write(&late_source, b"late-reader").unwrap();
        let late = case.path().join("late.mp4");
        make_fifo(&late);
        let late_fifo = late.clone();
        let reader = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(40));
            let mut file = std::fs::File::open(&late_fifo).unwrap();
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut buf).unwrap();
            buf
        });
        let status = super::copy_staged_status(&late_source, &late);
        assert!(matches!(status, super::CopyStatus::Done), "{status:?}");
        assert_eq!(reader.join().unwrap(), b"late-reader");
        assert_fifo(&late);

        let kept = case.path().join("kept.mp4");
        std::fs::write(&kept, b"kept").unwrap();
        let token = d2_rs_core::CancellationToken::new();
        token.expire();
        let _guard = super::super::watch::track_cancellation(token);
        let status = super::copy_staged_status(&source, &kept);
        drop(_guard);
        assert!(
            matches!(
                status,
                super::CopyStatus::Failed { opened: false, ref error }
                    if error == "context deadline exceeded"
            ),
            "{status:?}"
        );
        assert_eq!(std::fs::read(&kept).unwrap(), b"kept");
    }

    /// video_encoder_test.go read-only directory arms. Root skips them because
    /// it bypasses directory write permissions.
    #[cfg(unix)]
    #[test]
    fn staged_video_output_respects_directory_permissions() {
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        let case = CaseDir::new("ro");
        let ro = case.path().join("ro");
        std::fs::create_dir(&ro).unwrap();
        let existing = ro.join("movie.mp4");
        std::fs::write(&existing, b"old").unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
        let staged = super::stage_output(&existing, false).unwrap();
        assert!(!staged.atomic, "read-only parent still staged a sibling");
        let staged_path = staged.path.clone();
        std::fs::write(&staged.path, b"encoded-video-payload").unwrap();
        super::publish(&staged, &existing).unwrap();
        drop(staged);
        assert!(!staged_path.exists());
        assert_eq!(std::fs::read(&existing).unwrap(), b"encoded-video-payload");
        assert_eq!(unix_mode(&existing), 0o640);

        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
        let missing = ro.join("new.mp4");
        let error = super::stage_output(&missing, false)
            .err()
            .expect("stage succeeded");
        assert!(
            error.contains("permission denied"),
            "render would have started; stage returned {error}"
        );
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!missing.exists());
    }

    /// video_encoder_test.go "stdout canceled before publication".
    #[cfg(unix)]
    #[test]
    fn canceled_video_stdout_is_not_published() {
        let token = d2_rs_core::CancellationToken::new();
        token.cancel();
        let _guard = super::super::watch::track_cancellation(token);
        let error = super::publish_stdout(std::path::Path::new("missing-staged.mp4")).unwrap_err();
        drop(_guard);
        assert_eq!(error, "context canceled");
        assert!(
            unsafe { libc::fcntl(libc::STDOUT_FILENO, libc::F_GETFD) } >= 0,
            "canceled stdout publication closed the writer"
        );
    }

    /// video_stdout.go: the staged movie is streamed, then the writer is
    /// closed so the reader observes EOF.
    #[cfg(unix)]
    #[test]
    fn video_stdout_copy_streams_then_closes() {
        let case = CaseDir::new("stdout-copy");
        let source = case.path().join("staged.mp4");
        let payload = b"encoded-video-payload";
        std::fs::write(&source, payload).unwrap();
        let mut fds = [0_i32; 2];
        assert_eq!(
            unsafe { libc::pipe(fds.as_mut_ptr()) },
            0,
            "{}",
            std::io::Error::last_os_error()
        );
        let read_fd = fds[0];
        let write_fd = fds[1];
        let reader = std::thread::spawn(move || {
            use std::os::unix::io::FromRawFd;
            let mut file = unsafe { std::fs::File::from_raw_fd(read_fd) };
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut buf).unwrap();
            buf
        });
        let mut src = std::fs::File::open(&source).unwrap();
        super::copy_cancellable(&mut src, write_fd, std::path::Path::new("-")).unwrap();
        assert_eq!(reader.join().unwrap(), payload);
        assert_eq!(unsafe { libc::fcntl(write_fd, libc::F_GETFD) }, -1);
    }

    /// video_stdout_test.go TestMP4BlockedStdout, on a pipe this process
    /// created. The inherited-stdout case is the subprocess below.
    #[cfg(unix)]
    #[test]
    fn blocked_video_stdout_copy_cancels() {
        let case = CaseDir::new("stdout-block");
        let source = case.path().join("staged.mp4");
        std::fs::write(&source, vec![0_u8; 8 << 20]).unwrap();
        let mut fds = [0_i32; 2];
        assert_eq!(
            unsafe { libc::pipe(fds.as_mut_ptr()) },
            0,
            "{}",
            std::io::Error::last_os_error()
        );
        let read_fd = fds[0];
        let write_fd = fds[1];
        let token = d2_rs_core::CancellationToken::new();
        let expirer = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            expirer.expire();
        });
        let _guard = super::super::watch::track_cancellation(token);
        let start = std::time::Instant::now();
        let mut src = std::fs::File::open(&source).unwrap();
        let error =
            super::copy_cancellable(&mut src, write_fd, std::path::Path::new("-")).unwrap_err();
        let elapsed = start.elapsed();
        drop(_guard);
        unsafe { libc::close(read_fd) };
        assert_eq!(error, "context deadline exceeded");
        assert!(elapsed < std::time::Duration::from_secs(5), "{elapsed:?}");
        assert_eq!(unsafe { libc::fcntl(write_fd, libc::F_GETFD) }, -1);
    }

    /// video_stdout_test.go TestMP4BlockedStdout. An inherited, unread pipe
    /// must return `context deadline exceeded` instead of blocking in write.
    #[cfg(unix)]
    #[test]
    fn blocked_inherited_video_stdout_cancels() {
        const HELPER: &str = "D2_TEST_BLOCKED_VIDEO_STDOUT";
        if std::env::var_os(HELPER).is_some() {
            let token = d2_rs_core::CancellationToken::new();
            let expirer = token.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                expirer.expire();
            });
            let _guard = super::super::watch::track_cancellation(token);
            let mut src = std::io::Cursor::new(vec![0_u8; 8 << 20]);
            let error =
                super::copy_cancellable(&mut src, libc::STDOUT_FILENO, std::path::Path::new("-"))
                    .expect_err("blocked stdout copy returned");
            if error != "context deadline exceeded" {
                eprintln!("blocked stdout copy: {error}");
                let _ = std::io::stderr().flush();
                std::process::exit(1);
            }
            eprintln!("blocked-stdout-cancelled");
            let _ = std::io::stderr().flush();
            std::process::exit(0);
        }

        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("video::tests::blocked_inherited_video_stdout_cancels")
            .arg("--exact")
            .arg("--nocapture")
            .env(HELPER, "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let start = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if start.elapsed() > std::time::Duration::from_secs(10) {
                let _ = child.kill();
                panic!("stdout cancellation failed");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
        }
        assert!(
            status.success() && stderr.contains("blocked-stdout-cancelled"),
            "status {status}, stderr {stderr}"
        );
    }
}
