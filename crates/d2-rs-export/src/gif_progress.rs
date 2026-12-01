// SPDX-License-Identifier: MPL-2.0
//! Still-board GIF schedule and progress footer from D2 v0.10.1.
//!
//! `d2cli/raster.go` keeps a motionless board as one graphic-control hold
//! (`1 + (delay-1)/65535` pictures) instead of a 30fps repeat. `gif_progress.go`
//! then inserts intermediate pictures so the footer line can move, and
//! `d2animate.ProgressLineHeight` extends the canvas under the artwork.

use crate::ExportError;
use crate::gif_delta::{PalettedCanvas, encode_opaque_overlay};
use crate::gif_quantize;

const PROGRESS_GAP: u32 = 8;
const PROGRESS_LINE_MAX: u32 = 6;
const PROGRESS_TRACK_OPACITY: f64 = 0.24;
const GIF_MAX_FRAMES: i64 = 1_800;
const GIF_MAX_NORMALIZED_PIXELS: i64 = 256 * 1024 * 1024;
const GIF_MAX_DELAY_CS: usize = 65_535;

/// Centiseconds of one still hold, matching `xgif.StepDelay` at elapsed zero.
fn still_hold_centiseconds(interval_ms: u64) -> Result<usize, ExportError> {
    let centiseconds = interval_ms / 10 + u64::from(!interval_ms.is_multiple_of(10));
    usize::try_from(centiseconds)
        .map_err(|_| ExportError::Gif("GIF animation interval is too large".into()))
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
fn inverse_contrast(background: [u8; 3]) -> [u8; 3] {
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
    // and send its old pixels to their nearest remaining color.
    let mut counts = [0_u32; 256];
    for &pixel in pixels.iter() {
        counts[usize::from(pixel)] += 1;
    }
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
    encode_still_boards(&[(rgba, width, height)], None, None, interval_ms, None)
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

struct PlacedBoard {
    palette: Vec<[u8; 4]>,
    base: Vec<u8>,
    track_index: u8,
    ink_index: u8,
    needs_track: bool,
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
    let mut canvas = vec![background; stride * usize::from(canvas_height as u16)];
    let [ox, oy] = [usize::from(offset[0] as u16), usize::from(offset[1] as u16)];
    for (row, pixels) in quantized
        .indices
        .chunks_exact(usize::from(width as u16))
        .enumerate()
    {
        let start = (oy + row) * stride + ox;
        canvas[start..start + pixels.len()].copy_from_slice(pixels);
    }
    // Counts see the normalized canvas, including the background-filled footer,
    // before each reservation. Paint then overwrites that footer.
    let board_index = progress_color_index(
        &mut palette,
        &mut canvas,
        [board_rgb[0], board_rgb[1], board_rgb[2], 255],
        true,
        &[],
    )
    .expect("board reservation remaps a used slot");
    let covers = offset == [0, 0] && width == canvas_w && height == canvas_h;
    if board_rgb != [255, 255, 255] && !covers {
        let (bw, bh) = (usize::from(width as u16), usize::from(height as u16));
        let board_h = usize::from(canvas_h as u16);
        fill_rect(&mut canvas, stride, 0, 0, stride, oy, board_index);
        fill_rect(&mut canvas, stride, 0, oy, ox, bh, board_index);
        fill_rect(
            &mut canvas,
            stride,
            ox + bw,
            oy,
            stride - (ox + bw),
            bh,
            board_index,
        );
        fill_rect(
            &mut canvas,
            stride,
            0,
            oy + bh,
            stride,
            board_h - (oy + bh),
            board_index,
        );
    }
    let footer_index = if footer_rgb == board_rgb {
        board_index
    } else {
        progress_color_index(
            &mut palette,
            &mut canvas,
            [footer_rgb[0], footer_rgb[1], footer_rgb[2], 255],
            true,
            &[usize::from(board_index)],
        )
        .expect("footer reservation remaps a used slot")
    };
    let footer_top = usize::from(canvas_h as u16);
    fill_rect(
        &mut canvas,
        stride,
        0,
        footer_top,
        stride,
        usize::from((canvas_height - canvas_h) as u16),
        footer_index,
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
            [track[0], track[1], track[2], 255],
            true,
            &protected,
        )
        .expect("track reservation remaps a used slot");
        // The first picture of this pose paints the unplayed span before ink
        // is reserved, so those pixels count toward the track slot.
        fill_line(
            &mut canvas,
            stride,
            usize::from(first_extent as u16),
            stride,
            line_top,
            line_h,
            index,
            gaps,
        );
        protected.push(usize::from(index));
        index
    } else {
        0
    };
    let ink = inverse_contrast(footer_rgb);
    let ink_color = [ink[0], ink[1], ink[2], 255];
    // Frame 0 of a multi-picture hold reserves ink without remapping. A later
    // picture retries with remapping before any ink is painted; the counts
    // have not changed, so the retry can happen now.
    let ink_index = progress_color_index(
        &mut palette,
        &mut canvas,
        ink_color,
        first_extent > 0,
        &protected,
    )
    .or_else(|| progress_color_index(&mut palette, &mut canvas, ink_color, true, &protected))
    .unwrap_or(255);
    PlacedBoard {
        palette,
        base: canvas,
        track_index,
        ink_index,
        needs_track,
    }
}

/// Motionless boards on one canvas. Each board is one graphic-control hold,
/// then `splitProgressHolds` across every hold. Unrelated boards are centered
/// on the largest board; a caller that already measured a shared camera passes
/// those offsets. The footer hangs below that board canvas.
pub(crate) fn encode_still_boards(
    boards: &[(&[u8], u32, u32)],
    canvas: Option<[u32; 2]>,
    offsets: Option<&[[u32; 2]]>,
    interval_ms: u64,
    mattes: Option<&[GifRasterMatte]>,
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
    let prepared = placed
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
            )
        })
        .collect::<Vec<_>>();
    let stride = usize::from(canvas_w as u16);
    let line_top = usize::from(canvas_h as u16) + usize::from(PROGRESS_GAP as u16);
    let line_h = usize::from(line as u16);
    let mut frames = Vec::with_capacity(delays.len());
    elapsed = 0;
    for (index, &delay) in delays.iter().enumerate() {
        let last = index + 1 == delays.len();
        let extent = if last || total == 0 {
            stride
        } else {
            (u64::from(canvas_w) * elapsed / total) as usize
        };
        let board = &prepared[owners[index]];
        let mut canvas = board.base.clone();
        if board.needs_track && extent < stride {
            fill_line(
                &mut canvas,
                stride,
                extent,
                stride,
                line_top,
                line_h,
                board.track_index,
                &gaps,
            );
        }
        if extent > 0 {
            fill_line(
                &mut canvas,
                stride,
                0,
                extent,
                line_top,
                line_h,
                board.ink_index,
                &gaps,
            );
        }
        frames.push(canvas);
        elapsed += u64::from(delay);
    }
    let overlays = frames
        .iter()
        .enumerate()
        .map(|(index, indices)| PalettedCanvas {
            width: canvas_w,
            height: canvas_height,
            stride: canvas_w,
            indices,
            palette: &prepared[owners[index]].palette,
        })
        .collect::<Vec<_>>();
    encode_opaque_overlay(&overlays, &delays, Some(&mut |_indices, _palette| {}))
        .map_err(ExportError::Gif)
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
        let multi = encode_still_boards(&[(&rgba, width, height)], None, None, 1000, None).unwrap();
        assert_eq!(single, multi);
    }

    #[test]
    fn still_boards_center_a_narrower_board_and_cut_a_gap() {
        let wide = vec![255_u8; 40 * 20 * 4];
        let mut narrow = vec![255_u8; 10 * 20 * 4];
        narrow[4 * 4..8 * 4].copy_from_slice(&[
            255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
        ]);
        let encoded =
            encode_still_boards(&[(&wide, 40, 20), (&narrow, 10, 20)], None, None, 250, None)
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
}
