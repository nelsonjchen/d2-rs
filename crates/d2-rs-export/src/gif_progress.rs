// SPDX-License-Identifier: MPL-2.0
//! Still-board GIF schedule and progress footer from D2 v0.10.1.
//!
//! `d2cli/raster.go` keeps a motionless board as one graphic-control hold
//! (`1 + (delay-1)/65535` pictures) instead of a 30fps repeat. `gif_progress.go`
//! then inserts intermediate pictures so the footer line can move, and
//! `d2animate.ProgressLineHeight` extends the canvas under the artwork.

use std::borrow::Cow;

use crate::ExportError;
use crate::gif_delta::{PalettedCanvas, RetainedEncoder, encode_opaque_overlay};
use crate::gif_quantize;

const PROGRESS_GAP: u32 = 8;
const PROGRESS_LINE_MAX: u32 = 6;
pub(crate) const PROGRESS_TRACK_OPACITY: f64 = 0.24;
const GIF_MAX_FRAMES: i64 = 1_800;
const GIF_MAX_NORMALIZED_PIXELS: i64 = 256 * 1024 * 1024;
const GIF_MAX_DELAY_CS: usize = 65_535;

/// Centiseconds of one still hold, matching `xgif.StepDelay` at elapsed zero.
pub(crate) fn still_hold_centiseconds(interval_ms: u64) -> Result<usize, ExportError> {
    let centiseconds = interval_ms / 10 + u64::from(!interval_ms.is_multiple_of(10));
    usize::try_from(centiseconds)
        .map_err(|_| ExportError::Gif("GIF animation interval is too large".into()))
}

/// Graphic-control pictures for one motionless hold: `1 + (delay-1)/65535`.
pub fn gif_still_hold_frames(interval_ms: u64) -> Result<usize, ExportError> {
    let delay = still_hold_centiseconds(interval_ms)?;
    if delay == 0 {
        return Err(ExportError::Gif(
            "GIF animation interval must be positive".into(),
        ));
    }
    Ok(1 + (delay - 1) / GIF_MAX_DELAY_CS)
}

/// `d2animate.ProgressLineHeight`: 1% of the shorter side, clamped to 2..=6.
pub(crate) fn progress_line_height(width: u32, height: u32) -> u32 {
    if width == 0 || height == 0 {
        return 0;
    }
    let shorter = f64::from(width.min(height));
    let rounded = (shorter / 100.0).round() as u32;
    height.min(PROGRESS_LINE_MAX).min(rounded.max(2))
}

pub(crate) fn footer_height(width: u32, height: u32) -> u32 {
    PROGRESS_GAP + progress_line_height(width, height)
}

/// Still-hold count, then `splitProgressHolds` over the board canvas.
#[cfg(test)]
pub(crate) fn still_progress_delays(
    interval_ms: u64,
    width: u32,
    height: u32,
) -> Result<Vec<u16>, ExportError> {
    let delay = still_hold_centiseconds(interval_ms)?;
    if delay == 0 {
        return Err(ExportError::Gif(
            "GIF animation interval must be positive".into(),
        ));
    }
    // raster.go: another picture only when the hold no longer fits in one GCE.
    let holds = 1 + (delay - 1) / GIF_MAX_DELAY_CS;
    let mut base = Vec::with_capacity(holds);
    crate::append_gif_frame_delays(&mut base, delay, holds)?;
    split_progress_holds(&base, width, height)
}

#[cfg(test)]
fn split_progress_holds(delays: &[u16], width: u32, height: u32) -> Result<Vec<u16>, ExportError> {
    let owners = vec![0; delays.len()];
    Ok(split_progress_holds_owned(delays, &owners, width, height)?.0)
}

fn split_progress_holds_owned(
    delays: &[u16],
    owners: &[usize],
    width: u32,
    height: u32,
) -> Result<(Vec<u16>, Vec<usize>), ExportError> {
    debug_assert_eq!(delays.len(), owners.len());
    let extra_for = |delay: u16| -> i64 { (i64::from(delay) / 3 - 1).max(0) };
    let wanted: i64 = delays.iter().copied().map(extra_for).sum();
    let footer = footer_height(width, height);
    let pixels = i64::from(width) * i64::from(height.saturating_add(footer));
    let limit = if pixels > 0 {
        GIF_MAX_FRAMES.min(GIF_MAX_NORMALIZED_PIXELS / pixels)
    } else {
        0
    };
    let extra = wanted
        .min(i64::from(width))
        .min(limit - i64::try_from(delays.len()).unwrap_or(i64::MAX));
    if extra <= 0 {
        return Ok((delays.to_vec(), owners.to_vec()));
    }
    let mut out = Vec::new();
    let mut out_owners = Vec::new();
    let mut requested = 0_i64;
    let mut assigned = 0_i64;
    for (index, &delay) in delays.iter().enumerate() {
        requested += extra_for(delay);
        let next = requested * extra / wanted;
        let count = 1 + usize::try_from(next - assigned).unwrap_or(0);
        assigned = next;
        let before = out.len();
        crate::append_gif_frame_delays(&mut out, usize::from(delay), count)?;
        out_owners.extend(std::iter::repeat_n(owners[index], out.len() - before));
    }
    Ok((out, out_owners))
}

/// sRGB relative luminance, matching go-colorful `LinearRgb`.
fn luminance(color: [u8; 3]) -> f64 {
    let linear = |channel: u8| -> f64 {
        let value = f64::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color[0]) + 0.7152 * linear(color[1]) + 0.0722 * linear(color[2])
}

/// `lib/color.InverseContrast`.
pub(crate) fn inverse_contrast(background: [u8; 3]) -> [u8; 3] {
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

/// `animationProgressInk`: an explicit color replaces inverse contrast. The
/// track still blends the footer with inverse contrast.
fn chosen_ink(footer: [u8; 3], ink: Option<[u8; 3]>) -> [u8; 3] {
    ink.unwrap_or_else(|| inverse_contrast(footer))
}

pub(crate) fn blend(from: [u8; 3], to: [u8; 3], progress: f64) -> [u8; 3] {
    let mix = |left: u8, right: u8| -> u8 {
        (f64::from(left) + (f64::from(right) - f64::from(left)) * progress).round() as u8
    };
    [
        mix(from[0], to[0]),
        mix(from[1], to[1]),
        mix(from[2], to[2]),
    ]
}

/// `image/color.Palette.Index`: first minimum of four-channel `(d*d)>>2`.
fn palette_index(palette: &[[u8; 4]], color: [u8; 4]) -> usize {
    let target = color.map(|channel| u32::from(channel) * 0x101);
    let mut best = (u32::MAX, 0);
    for (index, entry) in palette.iter().enumerate() {
        let mut sum = 0_u32;
        for axis in 0..4 {
            let difference = target[axis].abs_diff(u32::from(entry[axis]) * 0x101);
            sum += (difference * difference) >> 2;
        }
        if sum < best.0 {
            best = (sum, index);
            if sum == 0 {
                break;
            }
        }
    }
    best.1
}

/// `gifProgressColorIndex`. `None` is Go's -1: every eligible slot is in use
/// and this picture is not allowed to remap it.
fn progress_color_index(
    palette: &mut Vec<[u8; 4]>,
    pixels: &mut [u8],
    counts: &mut [u32; 256],
    color: [u8; 4],
    remap_used: bool,
    protected: &[usize],
) -> Option<u8> {
    let nearest = palette_index(palette, color);
    if palette[nearest] == color {
        return Some(nearest as u8);
    }
    if palette.len() < 256 {
        palette.push(color);
        return Some((palette.len() - 1) as u8);
    }
    // A full table keeps opaque white. Reassign the least-used other slot
    // and send its old pixels to their nearest remaining color. `counts` is
    // the histogram a scan of `pixels` would build; callers update it when
    // they paint, so a second reservation does not walk the canvas again.
    let white = palette_index(palette, [255, 255, 255, 255]);
    let mut index = (white + 1) % 256;
    for _ in 0..256 {
        if !protected.contains(&index) && index != white {
            break;
        }
        index = (index + 1) % 256;
    }
    for candidate in 0..256 {
        if candidate != white
            && !protected.contains(&candidate)
            && counts[candidate] < counts[index]
        {
            index = candidate;
        }
    }
    if counts[index] != 0 && !remap_used {
        return None;
    }
    let old = palette[index];
    palette[index] = palette[white];
    if counts[index] != 0 {
        let mut replacement = palette_index(palette, old);
        if replacement == index {
            replacement = white;
        }
        let stolen = index as u8;
        let replacement = replacement as u8;
        let moved = counts[index];
        counts[usize::from(replacement)] += moved;
        counts[index] = 0;
        for pixel in pixels.iter_mut() {
            if *pixel == stolen {
                *pixel = replacement;
            }
        }
    }
    palette[index] = color;
    Some(index as u8)
}

fn pad_palette(palette: &mut Vec<[u8; 4]>) {
    let table = palette.len().max(2).next_power_of_two();
    palette.resize(table, [0, 0, 0, 255]);
}

/// `d2cli.rasterMattes`. `board` fills unused canvas; `footer` paints the
/// progress strip. A gradient root keeps the theme background as the footer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GifRasterMatte {
    pub board: [u8; 4],
    pub footer: [u8; 4],
}

/// Encode one motionless board: still hold, progress split, footer line.
#[cfg(test)]
pub(crate) fn encode_still_board(
    rgba: &[u8],
    width: u32,
    height: u32,
    interval_ms: u64,
) -> Result<Vec<u8>, ExportError> {
    encode_still_boards(
        &[(rgba, width, height)],
        None,
        None,
        interval_ms,
        None,
        true,
        None,
    )
}

fn corner_color(rgba: &[u8], width: u32) -> [u8; 3] {
    if rgba.len() < 4 || width == 0 {
        return [255, 255, 255];
    }
    if rgba[3] != 255 {
        return [255, 255, 255];
    }
    [rgba[0], rgba[1], rgba[2]]
}

fn fill_rect(
    canvas: &mut [u8],
    stride: usize,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    index: u8,
) {
    for row in 0..height {
        let start = (y + row) * stride + x;
        canvas[start..start + width].fill(index);
    }
}

/// `d2animate.ProgressTickX`.
fn progress_tick_x(elapsed: u64, total: u64, width: u32) -> u32 {
    if width < 2 || total == 0 || elapsed == 0 {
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

/// `d2animate.ProgressBoardGap` x-ranges, in canvas coordinates.
fn board_gaps(starts: &[u64], total: u64, width: u32, line: u32) -> Vec<(usize, usize)> {
    let mut gaps = Vec::new();
    let mut previous_end = 0_i32;
    let gap = i32::from(line.min(4) as u16) + 2;
    for &start in starts {
        let left = progress_tick_x(start, total, width) as i32 - gap / 2;
        if line == 0 || left - previous_end < gap || width as i32 - left < 2 * gap {
            continue;
        }
        let right = left + gap;
        gaps.push((left as usize, right as usize));
        previous_end = right;
    }
    gaps
}

fn fill_line(
    canvas: &mut [u8],
    stride: usize,
    x0: usize,
    x1: usize,
    y: usize,
    height: usize,
    index: u8,
    gaps: &[(usize, usize)],
) {
    if x0 >= x1 || height == 0 {
        return;
    }
    let mut x = x0;
    for &(left, right) in gaps {
        if left >= x1 {
            break;
        }
        if right <= x {
            continue;
        }
        if left > x {
            fill_rect(canvas, stride, x, y, left - x, height, index);
        }
        x = right.max(x);
        if x >= x1 {
            return;
        }
    }
    fill_rect(canvas, stride, x, y, x1 - x, height, index);
}
fn fill_rect_counted(
    canvas: &mut [u8],
    stride: usize,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    index: u8,
    counts: &mut [u32; 256],
) {
    if width == 0 || height == 0 {
        return;
    }
    let next = usize::from(index);
    for row in 0..height {
        let start = (y + row) * stride + x;
        for pixel in &mut canvas[start..start + width] {
            let old = usize::from(*pixel);
            if old != next {
                counts[old] -= 1;
                counts[next] += 1;
                *pixel = index;
            }
        }
    }
}

fn fill_line_counted(
    canvas: &mut [u8],
    stride: usize,
    x0: usize,
    x1: usize,
    y: usize,
    height: usize,
    index: u8,
    gaps: &[(usize, usize)],
    counts: &mut [u32; 256],
) {
    if x0 >= x1 || height == 0 {
        return;
    }
    let mut x = x0;
    for &(left, right) in gaps {
        if left >= x1 {
            break;
        }
        if right <= x {
            continue;
        }
        if left > x {
            fill_rect_counted(canvas, stride, x, y, left - x, height, index, counts);
        }
        x = right.max(x);
        if x >= x1 {
            return;
        }
    }
    fill_rect_counted(canvas, stride, x, y, x1 - x, height, index, counts);
}

fn tally(pixels: &[u8]) -> [u32; 256] {
    let mut counts = [0_u32; 256];
    for &pixel in pixels {
        counts[usize::from(pixel)] += 1;
    }
    counts
}

/// Writes each canvas byte once: board indices over a background fill. The
/// histogram is what a scan of that canvas would count. Callers keep the
/// board inside the canvas; every index in `0..len` is written before
/// `set_len`.
fn compose_canvas(
    indices: &[u8],
    width: usize,
    height: usize,
    ox: usize,
    oy: usize,
    stride: usize,
    canvas_height: usize,
    background: u8,
) -> (Vec<u8>, [u32; 256]) {
    let len = stride * canvas_height;
    let mut canvas = Vec::<u8>::with_capacity(len);
    let mut counts = [0_u32; 256];
    let spare = canvas.spare_capacity_mut();
    let bg = usize::from(background);
    for y in 0..canvas_height {
        let row = y * stride;
        if y < oy || y >= oy + height {
            for cell in &mut spare[row..row + stride] {
                cell.write(background);
            }
            counts[bg] += stride as u32;
            continue;
        }
        let src = &indices[(y - oy) * width..(y - oy) * width + width];
        for cell in &mut spare[row..row + ox] {
            cell.write(background);
        }
        counts[bg] += ox as u32;
        for (x, &pixel) in src.iter().enumerate() {
            spare[row + ox + x].write(pixel);
            counts[usize::from(pixel)] += 1;
        }
        let right = ox + width;
        for cell in &mut spare[row + right..row + stride] {
            cell.write(background);
        }
        counts[bg] += (stride - right) as u32;
    }
    // Safety: the loops above write every index in `0..len`, and nothing
    // reads a cell before that write.
    unsafe { canvas.set_len(len) };
    (canvas, counts)
}

/// `paletteWithBackground`: the appended white is the margin index. Paint still
/// searches for an exact footer color and may land on an earlier slot.
fn append_background_index(palette: &mut Vec<[u8; 4]>) -> u8 {
    pad_palette(palette);
    if palette.len() >= 256 {
        let mut brightest = (0_u32, 0_usize);
        for (index, color) in palette.iter().enumerate() {
            let sum = u32::from(color[0]) + u32::from(color[1]) + u32::from(color[2]);
            if sum > brightest.0 {
                brightest = (sum, index);
            }
        }
        palette[brightest.1] = [255, 255, 255, 255];
        return brightest.1 as u8;
    }
    let index = palette.len() as u8;
    palette.push([255, 255, 255, 255]);
    index
}

struct DeferredInk {
    color: [u8; 4],
    protected: Vec<usize>,
    counts: [u32; 256],
}

struct PlacedBoard {
    palette: Vec<[u8; 4]>,
    base: Vec<u8>,
    track_index: u8,
    ink_index: u8,
    needs_track: bool,
    /// Ink could not be reserved on the first picture without remapping.
    /// `gifProgressOverlay.paint` leaves `inkIndex` at -1 in that case and
    /// steals on the first picture that paints ink, so the global table stays
    /// the pre-steal palette.
    deferred_ink: Option<DeferredInk>,
}

fn place_board(
    rgba: &[u8],
    width: u32,
    height: u32,
    offset: [u32; 2],
    canvas_w: u32,
    canvas_h: u32,
    canvas_height: u32,
    needs_track: bool,
    first_extent: u32,
    gaps: &[(usize, usize)],
    matte: Option<GifRasterMatte>,
    ink: Option<[u8; 3]>,
) -> PlacedBoard {
    let quantized = gif_quantize::quantize(rgba, width as u16);
    let mut palette = quantized.palette;
    let background = append_background_index(&mut palette);
    let corner = corner_color(rgba, width);
    // Tests without a theme keep the corner pixel. The CLI passes
    // `boardRasterMattes`, which is the theme background even when a shape
    // covers the corner.
    let board_rgb = matte
        .map(|matte| [matte.board[0], matte.board[1], matte.board[2]])
        .unwrap_or(corner);
    let footer_rgb = matte
        .map(|matte| [matte.footer[0], matte.footer[1], matte.footer[2]])
        .unwrap_or(corner);
    let stride = usize::from(canvas_w as u16);
    let [ox, oy] = [usize::from(offset[0] as u16), usize::from(offset[1] as u16)];
    let (mut canvas, mut counts) = compose_canvas(
        &quantized.indices,
        usize::from(width as u16),
        usize::from(height as u16),
        ox,
        oy,
        stride,
        usize::from(canvas_height as u16),
        background,
    );
    // Counts see the normalized canvas, including the background-filled footer,
    // before each reservation. Paint then overwrites that footer and updates
    // the same counts, so the next reservation does not scan again.
    let board_index = progress_color_index(
        &mut palette,
        &mut canvas,
        &mut counts,
        [board_rgb[0], board_rgb[1], board_rgb[2], 255],
        true,
        &[],
    )
    .expect("board reservation remaps a used slot");
    let covers = offset == [0, 0] && width == canvas_w && height == canvas_h;
    if board_rgb != [255, 255, 255] && !covers {
        let (bw, bh) = (usize::from(width as u16), usize::from(height as u16));
        let board_h = usize::from(canvas_h as u16);
        fill_rect_counted(
            &mut canvas,
            stride,
            0,
            0,
            stride,
            oy,
            board_index,
            &mut counts,
        );
        fill_rect_counted(&mut canvas, stride, 0, oy, ox, bh, board_index, &mut counts);
        fill_rect_counted(
            &mut canvas,
            stride,
            ox + bw,
            oy,
            stride - (ox + bw),
            bh,
            board_index,
            &mut counts,
        );
        fill_rect_counted(
            &mut canvas,
            stride,
            0,
            oy + bh,
            stride,
            board_h - (oy + bh),
            board_index,
            &mut counts,
        );
    }
    let footer_index = if footer_rgb == board_rgb {
        board_index
    } else {
        progress_color_index(
            &mut palette,
            &mut canvas,
            &mut counts,
            [footer_rgb[0], footer_rgb[1], footer_rgb[2], 255],
            true,
            &[usize::from(board_index)],
        )
        .expect("footer reservation remaps a used slot")
    };
    let footer_top = usize::from(canvas_h as u16);
    fill_rect_counted(
        &mut canvas,
        stride,
        0,
        footer_top,
        stride,
        usize::from((canvas_height - canvas_h) as u16),
        footer_index,
        &mut counts,
    );
    let line_top = footer_top + usize::from(PROGRESS_GAP as u16);
    let line_h = usize::from(progress_line_height(canvas_w, canvas_h) as u16);
    let mut protected = vec![usize::from(board_index), usize::from(footer_index)];
    let track_index = if needs_track {
        let track = blend(
            footer_rgb,
            inverse_contrast(footer_rgb),
            PROGRESS_TRACK_OPACITY,
        );
        let index = progress_color_index(
            &mut palette,
            &mut canvas,
            &mut counts,
            [track[0], track[1], track[2], 255],
            true,
            &protected,
        )
        .expect("track reservation remaps a used slot");
        // The first picture of this pose paints the unplayed span before ink
        // is reserved, so those pixels count toward the track slot.
        fill_line_counted(
            &mut canvas,
            stride,
            usize::from(first_extent as u16),
            stride,
            line_top,
            line_h,
            index,
            gaps,
            &mut counts,
        );
        protected.push(usize::from(index));
        index
    } else {
        0
    };
    let ink = chosen_ink(footer_rgb, ink);
    let ink_color = [ink[0], ink[1], ink[2], 255];
    // Go reserves ink on picture 0 only when `remapUsed` is false
    // (`extent > lastWidth` is false, and `index == 0` still calls). A full
    // table returns -1 and does not steal. The steal runs on the first
    // picture whose ink span is nonempty, which changes that picture's
    // palette and remaps pixels into its delta. Retrying here would put the
    // ink color in the global table and hide the remap inside picture 0.
    let (ink_index, deferred_ink) = match progress_color_index(
        &mut palette,
        &mut canvas,
        &mut counts,
        ink_color,
        first_extent > 0,
        &protected,
    ) {
        Some(index) => (index, None),
        None => (
            0,
            Some(DeferredInk {
                color: ink_color,
                protected,
                counts,
            }),
        ),
    };
    PlacedBoard {
        palette,
        base: canvas,
        track_index,
        ink_index,
        needs_track,
        deferred_ink,
    }
}

/// Apply the deferred ink steal to the pose base. Later pictures clone that
/// base, so the remap is visible in the first ink delta and not in picture 0.
fn commit_deferred_ink(board: &mut PlacedBoard) {
    let Some(deferred) = board.deferred_ink.take() else {
        return;
    };
    let mut counts = deferred.counts;
    board.ink_index = progress_color_index(
        &mut board.palette,
        &mut board.base,
        &mut counts,
        deferred.color,
        true,
        &deferred.protected,
    )
    .expect("visible ink remaps a used slot");
}

fn paint_hold_line(
    canvas: &mut [u8],
    stride: usize,
    extent: usize,
    line_top: usize,
    line_h: usize,
    track_index: u8,
    ink_index: u8,
    needs_track: bool,
    gaps: &[(usize, usize)],
) {
    if needs_track && extent < stride {
        fill_line(
            canvas,
            stride,
            extent,
            stride,
            line_top,
            line_h,
            track_index,
            gaps,
        );
    }
    if extent > 0 {
        fill_line(canvas, stride, 0, extent, line_top, line_h, ink_index, gaps);
    }
}

/// Paint one delay onto a reused canvas. A new pose copies `base` once.
/// Later delays of that pose only extend the ink span: each frame is `base`
/// plus ink `0..extent`, and extent does not shrink inside a pose.
fn advance_hold_line(
    scratch: &mut Vec<u8>,
    board: &PlacedBoard,
    extent: usize,
    stride: usize,
    line_top: usize,
    line_h: usize,
    gaps: &[(usize, usize)],
    ink_extent: &mut usize,
    reset: bool,
) {
    if reset || extent < *ink_extent {
        scratch.clone_from(&board.base);
        paint_hold_line(
            scratch,
            stride,
            extent,
            line_top,
            line_h,
            board.track_index,
            board.ink_index,
            board.needs_track,
            gaps,
        );
        *ink_extent = extent;
        return;
    }
    if extent > *ink_extent {
        if board.needs_track && extent < stride {
            fill_line(
                scratch,
                stride,
                extent,
                stride,
                line_top,
                line_h,
                board.track_index,
                gaps,
            );
        }
        fill_line(
            scratch,
            stride,
            *ink_extent,
            extent,
            line_top,
            line_h,
            board.ink_index,
            gaps,
        );
        *ink_extent = extent;
    }
}

/// Stream progress frames. Cloning `base` per delay and then copying it again
/// in the overlay encoder is the cost `delta.go` avoids by borrowing the
/// frame it just painted.
fn encode_progress_overlays(
    prepared: &mut [PlacedBoard],
    owners: &[usize],
    delays: &[u16],
    canvas_w: u32,
    canvas_h: u32,
    canvas_height: u32,
    line: u32,
    gaps: &[(usize, usize)],
    total: u64,
) -> Result<Vec<u8>, ExportError> {
    let stride = usize::from(canvas_w as u16);
    let line_top = usize::from(canvas_h as u16) + usize::from(PROGRESS_GAP as u16);
    let line_h = usize::from(line as u16);
    let mut encoder =
        RetainedEncoder::new(canvas_w, canvas_height, delays.len()).map_err(ExportError::Gif)?;
    let mut scratch = Vec::new();
    let mut scratch_owner: Option<usize> = None;
    let mut ink_extent = 0_usize;
    let mut elapsed = 0_u64;
    for (index, &delay) in delays.iter().enumerate() {
        let last = index + 1 == delays.len();
        let extent = if last || total == 0 {
            stride
        } else {
            (u64::from(canvas_w) * elapsed / total) as usize
        };
        let owner = owners[index];
        // Picture 0 encoded the pre-steal palette. Steal before this picture
        // is cloned so its delta carries the remapped pixels and the local table.
        if prepared[owner].deferred_ink.is_some() && extent > 0 {
            commit_deferred_ink(&mut prepared[owner]);
            scratch_owner = None;
            ink_extent = 0;
        }
        let reset = scratch_owner != Some(owner);
        advance_hold_line(
            &mut scratch,
            &prepared[owner],
            extent,
            stride,
            line_top,
            line_h,
            gaps,
            &mut ink_extent,
            reset,
        );
        scratch_owner = Some(owner);
        let canvas = PalettedCanvas {
            width: canvas_w,
            height: canvas_height,
            stride: canvas_w,
            indices: &scratch,
            palette: &prepared[owner].palette,
        };
        encoder.push(&canvas, delay).map_err(ExportError::Gif)?;
        elapsed += u64::from(delay);
    }
    encoder.finish().map_err(ExportError::Gif)
}

/// `xgif.copyPaletteWithBackground`. A full table replaces the brightest entry.
/// `findWhiteIndex`'s exact-white check never hits `color.RGBA`: it compares the
/// 16-bit scaled channel to 255, so the score path is the whole rule.
fn palette_with_background(palette: &mut Vec<[u8; 4]>) -> u8 {
    if palette.len() == 256 {
        let mut brightest = (0_u32, 0_usize);
        for (index, color) in palette.iter().enumerate() {
            let sum = u32::from(color[0]) + u32::from(color[1]) + u32::from(color[2]);
            if sum > brightest.0 {
                brightest = (sum, index);
            }
        }
        palette[brightest.1] = [255, 255, 255, 255];
        return brightest.1 as u8;
    }
    let index = palette.len() as u8;
    palette.push([255, 255, 255, 255]);
    index
}

/// Streaming animated samples. `NormalizePalettedImage` pads and appends
/// white, then `extendSingleBoard` plus `paint` add the footer. The
/// incremental encoder writes full frames; it does not retain deltas.
pub(crate) fn encode_animated_progress(
    samples: &[(&[u8], u32, u32)],
    delays: &[u16],
    matte: Option<GifRasterMatte>,
    ink: Option<[u8; 3]>,
) -> Result<Vec<u8>, ExportError> {
    if samples.is_empty() || delays.len() != samples.len() {
        return Err(ExportError::Gif(
            "GIF encoding requires one delay per frame".into(),
        ));
    }
    let (first, width, height) = samples[0];
    if width == 0 || height == 0 || width > 65535 || height > 65535 {
        return Err(ExportError::Gif(
            "GIF canvas dimensions must be between 1 and 65535".into(),
        ));
    }
    if samples
        .iter()
        .any(|&(_, sample_w, sample_h)| sample_w != width || sample_h != height)
    {
        return Err(ExportError::Gif("GIF frame dimensions differ".into()));
    }
    let footer = footer_height(width, height);
    let canvas_h = height
        .checked_add(footer)
        .filter(|value| *value <= 65535)
        .ok_or_else(|| ExportError::Gif("GIF canvas height exceeds 65535 pixels".into()))?;
    let stride = usize::from(width as u16);
    let board_rows = usize::from(height as u16);
    // Footer rows survive the next pose's board copy so a full-palette steal
    // counts the previous overlay, matching `extendSingleBoard`.
    let mut canvas = vec![0_u8; stride * usize::from(canvas_h as u16)];
    let total: u64 = delays.iter().map(|delay| u64::from(*delay)).sum();
    let corner = corner_color(first, width);
    let board_rgb = matte
        .map(|matte| [matte.board[0], matte.board[1], matte.board[2]])
        .unwrap_or(corner);
    let footer_rgb = matte
        .map(|matte| [matte.footer[0], matte.footer[1], matte.footer[2]])
        .unwrap_or(corner);
    let mut encoder = crate::gif_encode::Encoder::new(samples.len(), true);
    let mut elapsed = 0_u64;
    for (index, (&(rgba, _, _), &delay)) in samples.iter().zip(delays).enumerate() {
        let last = index + 1 == samples.len();
        let extent = if last || total == 0 {
            width
        } else {
            u32::try_from(u64::from(width) * elapsed / total).unwrap_or(width)
        };
        let quantized = gif_quantize::quantize(rgba, width as u16);
        if quantized.indices.len() != stride * board_rows {
            return Err(ExportError::Gif(
                "GIF quantized frame does not cover the board".into(),
            ));
        }
        let mut palette = quantized.palette;
        let _background = append_background_index(&mut palette);
        for (row, pixels) in quantized.indices.chunks_exact(stride).enumerate() {
            let start = row * stride;
            canvas[start..start + stride].copy_from_slice(pixels);
        }
        paint_animated_pose(
            &mut canvas,
            &mut palette,
            width,
            height,
            canvas_h,
            extent,
            index == 0,
            board_rgb,
            footer_rgb,
            ink,
        )?;
        let frame = gif::Frame {
            width: width as u16,
            height: canvas_h as u16,
            delay,
            buffer: Cow::Borrowed(canvas.as_slice()),
            palette: Some(
                palette
                    .iter()
                    .flat_map(|color| [color[0], color[1], color[2]])
                    .collect(),
            ),
            ..gif::Frame::default()
        };
        encoder.write_frame(&frame);
        elapsed += u64::from(delay);
    }
    Ok(encoder.finish())
}

/// One new pose of `gifProgressOverlay.paint` on the streaming canvas.
fn paint_animated_pose(
    canvas: &mut [u8],
    palette: &mut Vec<[u8; 4]>,
    width: u32,
    height: u32,
    canvas_h: u32,
    extent: u32,
    first: bool,
    board_rgb: [u8; 3],
    footer_rgb: [u8; 3],
    ink: Option<[u8; 3]>,
) -> Result<(), ExportError> {
    let stride = usize::from(width as u16);
    let mut counts = tally(canvas);
    let board_index = reserve_progress(palette, canvas, &mut counts, board_rgb, true, &[])?;
    let footer_index = if footer_rgb == board_rgb {
        board_index
    } else {
        reserve_progress(
            palette,
            canvas,
            &mut counts,
            footer_rgb,
            true,
            &[usize::from(board_index)],
        )?
    };
    fill_rect_counted(
        canvas,
        stride,
        0,
        usize::from(height as u16),
        stride,
        usize::from((canvas_h - height) as u16),
        footer_index,
        &mut counts,
    );
    let line_top = usize::from(height as u16) + usize::from(PROGRESS_GAP as u16);
    let line_h = usize::from(progress_line_height(width, height) as u16);
    let mut protected = vec![usize::from(board_index), usize::from(footer_index)];
    if extent < width {
        let track = blend(
            footer_rgb,
            inverse_contrast(footer_rgb),
            PROGRESS_TRACK_OPACITY,
        );
        let track_index = reserve_progress(palette, canvas, &mut counts, track, true, &protected)?;
        protected.push(usize::from(track_index));
        fill_rect_counted(
            canvas,
            stride,
            usize::from(extent as u16),
            line_top,
            usize::from((width - extent) as u16),
            line_h,
            track_index,
            &mut counts,
        );
    }
    // Picture 0 reserves ink onto the global table only when that does not
    // remap a used slot. A full table leaves the color out; the next picture
    // steals on its own palette when its ink span is nonempty.
    if first || extent > 0 {
        let ink = chosen_ink(footer_rgb, ink);
        match progress_color_index(
            palette,
            canvas,
            &mut counts,
            [ink[0], ink[1], ink[2], 255],
            extent > 0,
            &protected,
        ) {
            Some(ink_index) if extent > 0 => {
                fill_rect_counted(
                    canvas,
                    stride,
                    0,
                    line_top,
                    usize::from(extent as u16),
                    line_h,
                    ink_index,
                    &mut counts,
                );
            }
            Some(_) => {}
            None if extent == 0 => {}
            None => {
                return Err(ExportError::Gif(
                    "GIF progress color has no palette slot".into(),
                ));
            }
        }
    }
    Ok(())
}

fn reserve_progress(
    palette: &mut Vec<[u8; 4]>,
    canvas: &mut [u8],
    counts: &mut [u32; 256],
    rgb: [u8; 3],
    remap: bool,
    protected: &[usize],
) -> Result<u8, ExportError> {
    progress_color_index(
        palette,
        canvas,
        counts,
        [rgb[0], rgb[1], rgb[2], 255],
        remap,
        protected,
    )
    .ok_or_else(|| ExportError::Gif("GIF progress color has no palette slot".into()))
}

/// Nil-paint still holds. One graphic-control delay per board, no footer, no
/// progress split. Margins use the appended background index.
fn encode_still_holds(
    boards: &[(&[u8], u32, u32)],
    canvas: Option<[u32; 2]>,
    offsets: Option<&[[u32; 2]]>,
    interval_ms: u64,
) -> Result<Vec<u8>, ExportError> {
    let [canvas_w, canvas_h] = canvas.unwrap_or_else(|| {
        boards
            .iter()
            .fold([0, 0], |[width, height], &(_, board_w, board_h)| {
                [width.max(board_w), height.max(board_h)]
            })
    });
    if canvas_w == 0 || canvas_h == 0 || canvas_w > 65535 || canvas_h > 65535 {
        return Err(ExportError::Gif(
            "GIF canvas dimensions must be between 1 and 65535".into(),
        ));
    }
    let delay = still_hold_centiseconds(interval_ms)?;
    if delay == 0 {
        return Err(ExportError::Gif(
            "GIF animation interval must be positive".into(),
        ));
    }
    let holds = 1 + (delay - 1) / GIF_MAX_DELAY_CS;
    let mut delays = Vec::new();
    let mut owners = Vec::new();
    for board in 0..boards.len() {
        let before = delays.len();
        crate::append_gif_frame_delays(&mut delays, delay, holds)?;
        owners.extend(std::iter::repeat_n(board, delays.len() - before));
    }
    if delays.len() > usize::try_from(GIF_MAX_FRAMES).unwrap_or(usize::MAX) {
        return Err(ExportError::Gif(format!(
            "GIF animation exceeds the {GIF_MAX_FRAMES}-frame limit"
        )));
    }
    crate::validate_gif_normalized_footprint(canvas_w, canvas_h, delays.len())?;
    let mut prepared = Vec::with_capacity(boards.len());
    for (index, &(rgba, width, height)) in boards.iter().enumerate() {
        if width == 0 || height == 0 || width > canvas_w || height > canvas_h {
            return Err(ExportError::Gif(format!(
                "GIF frame {index} dimensions {width}x{height} exceed {canvas_w}x{canvas_h} canvas"
            )));
        }
        let offset = offsets.map_or(
            [(canvas_w - width) / 2, (canvas_h - height) / 2],
            |offsets| offsets[index],
        );
        if offset[0] > canvas_w - width || offset[1] > canvas_h - height {
            return Err(ExportError::Gif(format!(
                "GIF frame {index} at offset ({}, {}) falls outside the {canvas_w}x{canvas_h} canvas",
                offset[0], offset[1]
            )));
        }
        let quantized = gif_quantize::quantize(rgba, width as u16);
        // `finishQuantizedRaster` pads to a power of two before
        // `copyPaletteWithBackground` appends white. The pad entries are
        // opaque black and count toward the logical palette length.
        let mut palette = quantized.palette;
        pad_palette(&mut palette);
        let background = palette_with_background(&mut palette);
        let stride = usize::from(canvas_w as u16);
        let mut indices = vec![background; stride * usize::from(canvas_h as u16)];
        let [ox, oy] = [usize::from(offset[0] as u16), usize::from(offset[1] as u16)];
        for (row, pixels) in quantized
            .indices
            .chunks_exact(usize::from(width as u16))
            .enumerate()
        {
            let start = (oy + row) * stride + ox;
            indices[start..start + pixels.len()].copy_from_slice(pixels);
        }
        prepared.push((palette, indices));
    }
    let frames = owners
        .iter()
        .map(|&owner| {
            let (palette, indices) = &prepared[owner];
            PalettedCanvas {
                width: canvas_w,
                height: canvas_h,
                stride: canvas_w,
                indices,
                palette,
            }
        })
        .collect::<Vec<_>>();
    encode_opaque_overlay(&frames, &delays, None).map_err(ExportError::Gif)
}

/// Motionless boards on one canvas. `progress` follows
/// `Config.ResolveAnimateProgress`: a configured interval paints the footer;
/// an automatic hold does not. Each progressing board is one graphic-control
/// hold, then `splitProgressHolds`. Unrelated boards are centered on the
/// largest board; a caller that already measured a shared camera passes those
/// offsets. The footer hangs below that board canvas.
pub(crate) fn encode_still_boards(
    boards: &[(&[u8], u32, u32)],
    canvas: Option<[u32; 2]>,
    offsets: Option<&[[u32; 2]]>,
    interval_ms: u64,
    mattes: Option<&[GifRasterMatte]>,
    progress: bool,
    ink: Option<[u8; 3]>,
) -> Result<Vec<u8>, ExportError> {
    if boards.is_empty() {
        return Err(ExportError::Gif("cannot create an empty GIF".into()));
    }
    if let Some(offsets) = offsets
        && offsets.len() != boards.len()
    {
        return Err(ExportError::Gif("GIF requires one offset per board".into()));
    }
    if let Some(mattes) = mattes
        && mattes.len() != boards.len()
    {
        return Err(ExportError::Gif("GIF requires one matte per board".into()));
    }
    if !progress {
        return encode_still_holds(boards, canvas, offsets, interval_ms);
    }
    let [canvas_w, canvas_h] = canvas.unwrap_or_else(|| {
        boards
            .iter()
            .fold([0, 0], |[width, height], &(_, board_w, board_h)| {
                [width.max(board_w), height.max(board_h)]
            })
    });
    if canvas_w == 0 || canvas_h == 0 || canvas_w > 65535 || canvas_h > 65535 {
        return Err(ExportError::Gif(
            "GIF canvas dimensions must be between 1 and 65535".into(),
        ));
    }
    let line = progress_line_height(canvas_w, canvas_h);
    let footer = PROGRESS_GAP + line;
    let canvas_height = canvas_h
        .checked_add(footer)
        .filter(|value| *value <= 65535)
        .ok_or_else(|| ExportError::Gif("GIF canvas height exceeds 65535 pixels".into()))?;
    let delay = still_hold_centiseconds(interval_ms)?;
    if delay == 0 {
        return Err(ExportError::Gif(
            "GIF animation interval must be positive".into(),
        ));
    }
    let holds = 1 + (delay - 1) / GIF_MAX_DELAY_CS;
    let mut base_delays = Vec::new();
    let mut base_owners = Vec::new();
    let mut starts_cs = Vec::new();
    let mut elapsed_cs = 0_u64;
    for board in 0..boards.len() {
        if elapsed_cs > 0 {
            starts_cs.push(elapsed_cs);
        }
        let before = base_delays.len();
        crate::append_gif_frame_delays(&mut base_delays, delay, holds)?;
        base_owners.extend(std::iter::repeat_n(board, base_delays.len() - before));
        elapsed_cs += delay as u64;
    }
    if base_delays.len() > usize::try_from(GIF_MAX_FRAMES).unwrap_or(usize::MAX) {
        return Err(ExportError::Gif(format!(
            "GIF animation exceeds the {GIF_MAX_FRAMES}-frame limit"
        )));
    }
    crate::validate_gif_normalized_footprint(canvas_w, canvas_height, base_delays.len())?;
    let (delays, owners) =
        split_progress_holds_owned(&base_delays, &base_owners, canvas_w, canvas_h)?;
    let mut placed = Vec::with_capacity(boards.len());
    for (index, &(rgba, width, height)) in boards.iter().enumerate() {
        if width == 0 || height == 0 || width > canvas_w || height > canvas_h {
            return Err(ExportError::Gif(format!(
                "GIF frame {index} dimensions {width}x{height} exceed {canvas_w}x{canvas_h} canvas"
            )));
        }
        let offset = offsets.map_or(
            [(canvas_w - width) / 2, (canvas_h - height) / 2],
            |offsets| offsets[index],
        );
        if offset[0] > canvas_w - width || offset[1] > canvas_h - height {
            return Err(ExportError::Gif(format!(
                "GIF frame {index} at offset ({}, {}) falls outside the {canvas_w}x{canvas_h} canvas",
                offset[0], offset[1]
            )));
        }
        placed.push((rgba, width, height, offset));
    }
    let total: u64 = delays.iter().map(|delay| u64::from(*delay)).sum();
    let gaps = board_gaps(&starts_cs, total, canvas_w, line);
    let mut needs_track = vec![false; boards.len()];
    let mut first_extent = vec![canvas_w; boards.len()];
    let mut seen = vec![false; boards.len()];
    let mut elapsed = 0_u64;
    for (index, (&delay, &owner)) in delays.iter().zip(&owners).enumerate() {
        let last = index + 1 == delays.len();
        let extent = if last || total == 0 {
            canvas_w
        } else {
            (u64::from(canvas_w) * elapsed / total) as u32
        };
        if !seen[owner] {
            seen[owner] = true;
            first_extent[owner] = extent;
        }
        if extent < canvas_w {
            needs_track[owner] = true;
        }
        elapsed += u64::from(delay);
    }
    let mut prepared = placed
        .iter()
        .enumerate()
        .map(|(index, &(rgba, width, height, offset))| {
            place_board(
                rgba,
                width,
                height,
                offset,
                canvas_w,
                canvas_h,
                canvas_height,
                needs_track[index],
                first_extent[index],
                &gaps,
                mattes.map(|mattes| mattes[index]),
                ink,
            )
        })
        .collect::<Vec<_>>();
    encode_progress_overlays(
        &mut prepared,
        &owners,
        &delays,
        canvas_w,
        canvas_h,
        canvas_height,
        line,
        &gaps,
        total,
    )
}
/// One raster on a mixed still/animated timeline.
#[derive(Clone, Copy)]
pub(crate) struct TimelineSample<'a> {
    pub rgba: &'a [u8],
    pub width: u32,
    pub height: u32,
}

/// `raster.go` `gifBoardFrames`: one offset and matte, one sample when the
/// board is a still hold, or the renderer's 30 fps samples when it moves.
pub(crate) struct TimelineBoard<'a> {
    pub samples: &'a [TimelineSample<'a>],
    pub offset: [u32; 2],
    pub matte: Option<GifRasterMatte>,
}

/// Mixed still/animated GIF. A one-sample board is one graphic-control hold
/// (`1 + (delay-1)/65535`). A sampled board distributes that hold with
/// `AppendFrameDelays`. Progress paints one footer across the film; an
/// automatic interval uses the nil-paint encoder.
pub(crate) fn encode_timeline(
    boards: &[TimelineBoard<'_>],
    canvas: Option<[u32; 2]>,
    interval_ms: u64,
    progress: bool,
    ink: Option<[u8; 3]>,
) -> Result<Vec<u8>, ExportError> {
    if boards.is_empty() {
        return Err(ExportError::Gif("cannot create an empty GIF".into()));
    }
    let delay = still_hold_centiseconds(interval_ms)?;
    if delay == 0 {
        return Err(ExportError::Gif(
            "GIF animation interval must be positive".into(),
        ));
    }
    let mut poses = Vec::new();
    let mut base_delays = Vec::new();
    let mut pose_owners = Vec::new();
    let mut starts_cs = Vec::new();
    let mut elapsed_cs = 0_u64;
    for (board_index, board) in boards.iter().enumerate() {
        if board.samples.is_empty() {
            return Err(ExportError::Gif(format!(
                "GIF board {board_index} has no rendered frames"
            )));
        }
        if elapsed_cs > 0 {
            starts_cs.push(elapsed_cs);
        }
        let before = base_delays.len();
        if board.samples.len() == 1 {
            let holds = 1 + (delay - 1) / GIF_MAX_DELAY_CS;
            crate::append_gif_frame_delays(&mut base_delays, delay, holds)?;
            poses.push((&board.samples[0], board.offset, board.matte));
            pose_owners.extend(std::iter::repeat_n(
                poses.len() - 1,
                base_delays.len() - before,
            ));
        } else {
            crate::append_gif_frame_delays(&mut base_delays, delay, board.samples.len())?;
            if base_delays.len() - before != board.samples.len() {
                return Err(ExportError::Gif(
                    "GIF animation frame count does not match the interval".into(),
                ));
            }
            for sample in board.samples {
                poses.push((sample, board.offset, board.matte));
                pose_owners.push(poses.len() - 1);
            }
        }
        elapsed_cs += delay as u64;
    }
    if base_delays.len() > usize::try_from(GIF_MAX_FRAMES).unwrap_or(usize::MAX) {
        return Err(ExportError::Gif(format!(
            "GIF animation exceeds the {GIF_MAX_FRAMES}-frame limit"
        )));
    }
    let [canvas_w, canvas_h] = canvas.unwrap_or_else(|| {
        poses
            .iter()
            .fold([0, 0], |[width, height], (sample, _, _)| {
                [width.max(sample.width), height.max(sample.height)]
            })
    });
    if canvas_w == 0 || canvas_h == 0 || canvas_w > 65535 || canvas_h > 65535 {
        return Err(ExportError::Gif(
            "GIF canvas dimensions must be between 1 and 65535".into(),
        ));
    }
    for (index, (sample, offset, _)) in poses.iter().enumerate() {
        if sample.rgba.len() != sample.width as usize * sample.height as usize * 4
            || sample.width == 0
            || sample.height == 0
            || sample.width > canvas_w
            || sample.height > canvas_h
        {
            return Err(ExportError::Gif(format!(
                "GIF frame {index} dimensions {}x{} exceed {canvas_w}x{canvas_h} canvas",
                sample.width, sample.height
            )));
        }
        if offset[0] > canvas_w - sample.width || offset[1] > canvas_h - sample.height {
            return Err(ExportError::Gif(format!(
                "GIF frame {index} at offset ({}, {}) falls outside the {canvas_w}x{canvas_h} canvas",
                offset[0], offset[1]
            )));
        }
    }
    if !progress {
        crate::validate_gif_normalized_footprint(canvas_w, canvas_h, base_delays.len())?;
        let prepared = poses
            .iter()
            .map(|(sample, offset, _)| place_hold(sample, *offset, canvas_w, canvas_h))
            .collect::<Vec<_>>();
        let frames = pose_owners
            .iter()
            .map(|&owner| {
                let (palette, indices) = &prepared[owner];
                PalettedCanvas {
                    width: canvas_w,
                    height: canvas_h,
                    stride: canvas_w,
                    indices,
                    palette,
                }
            })
            .collect::<Vec<_>>();
        return encode_opaque_overlay(&frames, &base_delays, None).map_err(ExportError::Gif);
    }
    let line = progress_line_height(canvas_w, canvas_h);
    let footer = PROGRESS_GAP + line;
    let canvas_height = canvas_h
        .checked_add(footer)
        .filter(|value| *value <= 65535)
        .ok_or_else(|| ExportError::Gif("GIF canvas height exceeds 65535 pixels".into()))?;
    if canvas_height > 32_768 {
        return Err(ExportError::Gif(
            "GIF progress footer exceeds the 32768-pixel height limit".into(),
        ));
    }
    crate::validate_gif_normalized_footprint(canvas_w, canvas_height, base_delays.len())?;
    let (delays, owners) =
        split_progress_holds_owned(&base_delays, &pose_owners, canvas_w, canvas_h)?;
    let total: u64 = delays.iter().map(|delay| u64::from(*delay)).sum();
    let gaps = board_gaps(&starts_cs, total, canvas_w, line);
    let mut needs_track = vec![false; poses.len()];
    let mut first_extent = vec![canvas_w; poses.len()];
    let mut seen = vec![false; poses.len()];
    let mut elapsed = 0_u64;
    for (index, (&delay, &owner)) in delays.iter().zip(&owners).enumerate() {
        let last = index + 1 == delays.len();
        let extent = if last || total == 0 {
            canvas_w
        } else {
            (u64::from(canvas_w) * elapsed / total) as u32
        };
        if !seen[owner] {
            seen[owner] = true;
            first_extent[owner] = extent;
        }
        if extent < canvas_w {
            needs_track[owner] = true;
        }
        elapsed += u64::from(delay);
    }
    let mut prepared = poses
        .iter()
        .enumerate()
        .map(|(index, (sample, offset, matte))| {
            place_board(
                sample.rgba,
                sample.width,
                sample.height,
                *offset,
                canvas_w,
                canvas_h,
                canvas_height,
                needs_track[index],
                first_extent[index],
                &gaps,
                *matte,
                ink,
            )
        })
        .collect::<Vec<_>>();
    encode_progress_overlays(
        &mut prepared,
        &owners,
        &delays,
        canvas_w,
        canvas_h,
        canvas_height,
        line,
        &gaps,
        total,
    )
}

/// One already-rendered pose on a caller-supplied GIF delay schedule.
pub(crate) struct OverlayPose<'a> {
    pub rgba: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub offset: [u32; 2],
    pub matte: Option<GifRasterMatte>,
}

/// `raster.go` progress overlay for a schedule the caller already built.
/// `owners[i]` is the pose repeated for `delays[i]`. `canvas` is the board
/// area; the footer is added here. Holds are split, the footer is painted,
/// and changed rectangles use disposal 1.
pub(crate) fn encode_scheduled_progress(
    poses: &[OverlayPose<'_>],
    owners: &[usize],
    delays: &[u16],
    canvas: [u32; 2],
    board_starts_cs: &[u64],
    ink: Option<[u8; 3]>,
) -> Result<Vec<u8>, ExportError> {
    if poses.is_empty() || delays.is_empty() {
        return Err(ExportError::Gif("cannot create an empty GIF".into()));
    }
    if owners.len() != delays.len() || owners.iter().any(|owner| *owner >= poses.len()) {
        return Err(ExportError::Gif(
            "GIF encoding requires one pose per delay".into(),
        ));
    }
    let [canvas_w, canvas_h] = canvas;
    if canvas_w == 0 || canvas_h == 0 || canvas_w > 65535 || canvas_h > 65535 {
        return Err(ExportError::Gif(
            "GIF canvas dimensions must be between 1 and 65535".into(),
        ));
    }
    for (index, pose) in poses.iter().enumerate() {
        if pose.rgba.len() != pose.width as usize * pose.height as usize * 4
            || pose.width == 0
            || pose.height == 0
            || pose.width > canvas_w
            || pose.height > canvas_h
            || pose.offset[0] > canvas_w - pose.width
            || pose.offset[1] > canvas_h - pose.height
        {
            return Err(ExportError::Gif(format!(
                "GIF frame {index} dimensions {}x{} exceed {canvas_w}x{canvas_h} canvas",
                pose.width, pose.height
            )));
        }
    }
    let line = progress_line_height(canvas_w, canvas_h);
    let footer = PROGRESS_GAP + line;
    let canvas_height = canvas_h
        .checked_add(footer)
        .filter(|value| *value <= 65535)
        .ok_or_else(|| ExportError::Gif("GIF canvas height exceeds 65535 pixels".into()))?;
    if canvas_height > 32_768 {
        return Err(ExportError::Gif(
            "GIF progress footer exceeds the 32768-pixel height limit".into(),
        ));
    }
    crate::validate_gif_normalized_footprint(canvas_w, canvas_height, delays.len())?;
    let (delays, owners) = split_progress_holds_owned(delays, owners, canvas_w, canvas_h)?;
    let total: u64 = delays.iter().map(|delay| u64::from(*delay)).sum();
    let gaps = board_gaps(board_starts_cs, total, canvas_w, line);
    let mut needs_track = vec![false; poses.len()];
    let mut first_extent = vec![canvas_w; poses.len()];
    let mut seen = vec![false; poses.len()];
    let mut elapsed = 0_u64;
    for (index, (&delay, &owner)) in delays.iter().zip(&owners).enumerate() {
        let last = index + 1 == delays.len();
        let extent = if last || total == 0 {
            canvas_w
        } else {
            (u64::from(canvas_w) * elapsed / total) as u32
        };
        if !seen[owner] {
            seen[owner] = true;
            first_extent[owner] = extent;
        }
        if extent < canvas_w {
            needs_track[owner] = true;
        }
        elapsed += u64::from(delay);
    }
    let mut prepared = poses
        .iter()
        .enumerate()
        .map(|(index, pose)| {
            place_board(
                pose.rgba,
                pose.width,
                pose.height,
                pose.offset,
                canvas_w,
                canvas_h,
                canvas_height,
                needs_track[index],
                first_extent[index],
                &gaps,
                pose.matte,
                ink,
            )
        })
        .collect::<Vec<_>>();
    encode_progress_overlays(
        &mut prepared,
        &owners,
        &delays,
        canvas_w,
        canvas_h,
        canvas_height,
        line,
        &gaps,
        total,
    )
}

/// Nil-paint placement from `encode_still_holds`: pad, append white, copy
/// the sample at the board offset. Margins stay the background index.
fn place_hold(
    sample: &TimelineSample<'_>,
    offset: [u32; 2],
    canvas_w: u32,
    canvas_h: u32,
) -> (Vec<[u8; 4]>, Vec<u8>) {
    let quantized = gif_quantize::quantize(sample.rgba, sample.width as u16);
    let mut palette = quantized.palette;
    pad_palette(&mut palette);
    let background = palette_with_background(&mut palette);
    let stride = usize::from(canvas_w as u16);
    let mut indices = vec![background; stride * usize::from(canvas_h as u16)];
    let [ox, oy] = [usize::from(offset[0] as u16), usize::from(offset[1] as u16)];
    for (row, pixels) in quantized
        .indices
        .chunks_exact(usize::from(sample.width as u16))
        .enumerate()
    {
        let start = (oy + row) * stride + ox;
        indices[start..start + pixels.len()].copy_from_slice(pixels);
    }
    (palette, indices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_schedule_matches_v0101_holds() {
        // 10ms and 250ms coincide with the old 30fps delays; 1000ms does not.
        // v0.10.1 d2cli/raster.go still hold + gif_progress.go splitProgressHolds.
        assert_eq!(still_progress_delays(10, 255, 268).unwrap(), vec![1]);
        assert_eq!(
            still_progress_delays(250, 255, 268).unwrap(),
            vec![3, 3, 3, 3, 3, 3, 3, 4]
        );
        let mut thousand = vec![3_u16; 32];
        thousand.push(4);
        assert_eq!(still_progress_delays(1000, 255, 268).unwrap(), thousand);
    }

    #[test]
    fn still_board_paints_a_footer_and_advances_ink() {
        let width = 40_u32;
        let height = 20_u32;
        let mut rgba = vec![255_u8; (width * height) as usize * 4];
        rgba[0..4].copy_from_slice(&[255, 255, 255, 255]);
        let encoded = encode_still_board(&rgba, width, height, 1000).unwrap();
        assert!(encoded.starts_with(b"GIF89a"));
        let mut decoder = gif::DecodeOptions::new();
        decoder.set_color_output(gif::ColorOutput::RGBA);
        let mut reader = decoder.read_info(std::io::Cursor::new(encoded)).unwrap();
        let line = progress_line_height(width, height);
        let canvas_height = height + PROGRESS_GAP + line;
        let track_at = ((height + PROGRESS_GAP) as usize * width as usize) * 4;
        assert_eq!(
            (reader.width(), reader.height()),
            (width as u16, canvas_height as u16)
        );
        let mut count = 0_usize;
        let mut first_track = [0_u8; 3];
        let mut first_delay = 0_u16;
        let mut last_delay = 0_u16;
        let mut last_has_ink = false;
        while let Some(frame) = reader.read_next_frame().unwrap() {
            if count == 0 {
                first_delay = frame.delay;
                first_track.copy_from_slice(&frame.buffer[track_at..track_at + 3]);
            }
            last_delay = frame.delay;
            last_has_ink = frame
                .buffer
                .chunks_exact(4)
                .any(|pixel| pixel[..3] == [0, 0, 0]);
            count += 1;
        }
        assert_eq!(first_delay, 3);
        assert_eq!(first_track, [194, 194, 194]);
        assert_eq!(count, 33);
        assert_eq!(last_delay, 4);
        assert!(last_has_ink, "last progress patch should carry black ink");
    }
    #[test]
    fn still_boards_one_board_matches_the_single_board_encoder() {
        let width = 40_u32;
        let height = 20_u32;
        let rgba = vec![255_u8; (width * height * 4) as usize];
        let single = encode_still_board(&rgba, width, height, 1000).unwrap();
        let multi = encode_still_boards(
            &[(&rgba, width, height)],
            None,
            None,
            1000,
            None,
            true,
            None,
        )
        .unwrap();
        assert_eq!(single, multi);
    }

    #[test]
    fn still_boards_center_a_narrower_board_and_cut_a_gap() {
        let wide = vec![255_u8; 40 * 20 * 4];
        let mut narrow = vec![255_u8; 10 * 20 * 4];
        narrow[4 * 4..8 * 4].copy_from_slice(&[
            255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
        ]);
        let encoded = encode_still_boards(
            &[(&wide, 40, 20), (&narrow, 10, 20)],
            None,
            None,
            250,
            None,
            true,
            None,
        )
        .unwrap();
        let mut decoder = gif::DecodeOptions::new();
        decoder.set_color_output(gif::ColorOutput::RGBA);
        let mut reader = decoder.read_info(std::io::Cursor::new(encoded)).unwrap();
        assert_eq!((reader.width(), reader.height()), (40, 30));
        let mut canvas = vec![0_u8; 40 * 30 * 4];
        let mut count = 0_usize;
        let mut first_line = [0_u8; 3];
        let mut first_gap = [0_u8; 4];
        while let Some(frame) = reader.read_next_frame().unwrap() {
            let left = usize::from(frame.left);
            let top = usize::from(frame.top);
            let width = usize::from(frame.width);
            for row in 0..usize::from(frame.height) {
                let src = row * width * 4;
                let dst = ((top + row) * 40 + left) * 4;
                canvas[dst..dst + width * 4].copy_from_slice(&frame.buffer[src..src + width * 4]);
            }
            if count == 0 {
                first_line.copy_from_slice(&canvas[(28 * 40) * 4..(28 * 40) * 4 + 3]);
                first_gap.copy_from_slice(&canvas[(28 * 40 + 18) * 4..(28 * 40 + 19) * 4]);
            }
            count += 1;
        }
        assert_eq!(count, 16);
        assert_eq!(first_line, [194, 194, 194]);
        assert_eq!(first_gap, [255, 255, 255, 255]);
        assert_eq!(
            &canvas[(28 * 40 + 18) * 4..(28 * 40 + 19) * 4],
            &[255, 255, 255, 255]
        );
        assert_eq!(&canvas[19 * 4..19 * 4 + 3], &[255, 0, 0]);
        assert_eq!(&canvas[15 * 4..15 * 4 + 3], &[255, 255, 255]);
        assert_eq!(&canvas[..3], &[255, 255, 255]);
    }

    #[test]
    fn unset_interval_encodes_one_hold_without_a_footer() {
        // v0.10.1 main.go ResolveAnimateProgress: an automatic interval does not
        // enable progress. The nil-paint encoder writes one GCE hold and no loop.
        let width = 40_u32;
        let height = 20_u32;
        let rgba = vec![255_u8; (width * height * 4) as usize];
        let encoded = encode_still_boards(
            &[(&rgba, width, height)],
            None,
            None,
            1000,
            None,
            false,
            None,
        )
        .unwrap();
        assert!(encoded.starts_with(b"GIF89a"));
        assert!(!encoded.windows(11).any(|window| window == b"NETSCAPE2.0"));
        let mut decoder = gif::DecodeOptions::new();
        decoder.set_color_output(gif::ColorOutput::RGBA);
        let mut reader = decoder.read_info(std::io::Cursor::new(encoded)).unwrap();
        assert_eq!(
            (reader.width(), reader.height()),
            (width as u16, height as u16)
        );
        let frame = reader.read_next_frame().unwrap().unwrap();
        assert_eq!(frame.delay, 100);
        assert!(reader.read_next_frame().unwrap().is_none());
    }
    #[test]
    fn timeline_one_sample_matches_still_boards() {
        let width = 40_u32;
        let height = 20_u32;
        let rgba = vec![255_u8; (width * height * 4) as usize];
        let sample = [TimelineSample {
            rgba: &rgba,
            width,
            height,
        }];
        let board = [TimelineBoard {
            samples: &sample,
            offset: [0, 0],
            matte: None,
        }];
        for progress in [false, true] {
            let still = encode_still_boards(
                &[(&rgba, width, height)],
                None,
                None,
                1000,
                None,
                progress,
                None,
            )
            .unwrap();
            let timeline =
                encode_timeline(&board, Some([width, height]), 1000, progress, None).unwrap();
            assert_eq!(timeline, still, "progress={progress}");
        }
    }

    #[test]
    fn mixed_timeline_holds_a_still_board_and_samples_the_animated_one() {
        // 250ms: still hold splits into eight pictures; eight animated samples
        // stay on the 3/4cs clock. The footer hangs under the shared canvas.
        let width = 40_u32;
        let height = 20_u32;
        let still_px = vec![255_u8; (width * height * 4) as usize];
        let mut animated_px = vec![255_u8; (width * height * 4) as usize];
        animated_px[0] = 200;
        let still_sample = [TimelineSample {
            rgba: &still_px,
            width,
            height,
        }];
        let animated = vec![
            TimelineSample {
                rgba: &animated_px,
                width,
                height,
            };
            8
        ];
        let boards = [
            TimelineBoard {
                samples: &still_sample,
                offset: [0, 0],
                matte: None,
            },
            TimelineBoard {
                samples: &animated,
                offset: [0, 0],
                matte: None,
            },
        ];
        let encoded = encode_timeline(&boards, Some([width, height]), 250, true, None).unwrap();
        let mut decoder = gif::DecodeOptions::new();
        decoder.set_color_output(gif::ColorOutput::RGBA);
        let mut reader = decoder.read_info(std::io::Cursor::new(encoded)).unwrap();
        assert_eq!(
            (reader.width(), reader.height()),
            (width as u16, (height + footer_height(width, height)) as u16)
        );
        let mut delays = Vec::new();
        while let Some(frame) = reader.read_next_frame().unwrap() {
            delays.push(frame.delay);
        }
        let mut expected = vec![3_u16; 7];
        expected.push(4);
        expected.extend_from_slice(&[3, 3, 3, 3, 3, 3, 3, 4]);
        assert_eq!(delays, expected);
    }
    #[test]
    fn reused_progress_scratch_matches_a_fresh_clone() {
        let width = 48_u32;
        let height = 16_u32;
        let mut rgba = vec![255_u8; (width * height * 4) as usize];
        rgba[0..4].copy_from_slice(&[10, 20, 30, 255]);
        let line = progress_line_height(width, height);
        let canvas_height = height + PROGRESS_GAP + line;
        let gaps = [(10_usize, 14)];
        let board = place_board(
            &rgba,
            width,
            height,
            [0, 0],
            width,
            height,
            canvas_height,
            true,
            4,
            &gaps,
            None,
            None,
        );
        let stride = usize::from(width as u16);
        let line_top = usize::from(height as u16) + usize::from(PROGRESS_GAP as u16);
        let line_h = usize::from(line as u16);
        let mut scratch = Vec::new();
        let mut ink_extent = 0_usize;
        for (extent, reset) in [
            (4_usize, true),
            (12, false),
            (20, false),
            (8, true),
            (30, false),
            (48, false),
        ] {
            advance_hold_line(
                &mut scratch,
                &board,
                extent,
                stride,
                line_top,
                line_h,
                &gaps,
                &mut ink_extent,
                reset,
            );
            let mut expected = board.base.clone();
            paint_hold_line(
                &mut expected,
                stride,
                extent,
                line_top,
                line_h,
                board.track_index,
                board.ink_index,
                board.needs_track,
                &gaps,
            );
            assert_eq!(scratch, expected, "extent {extent} reset {reset}");
        }
    }
}
