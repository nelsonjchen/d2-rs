// SPDX-License-Identifier: MPL-2.0
//! Opaque GIF overlay deltas from D2 v0.10.1 `lib/xgif/delta.go`.
//!
//! When a paint callback mutates successive frames, changed rectangles are
//! encoded with disposal mode 1 (keep) so the previous picture stays in
//! place. Identical frames still emit a 1x1 patch so the authored delay is
//! retained. The no-paint path in `gif_encode` is unchanged.

use std::borrow::Cow;

use crate::gif_encode::lzw;

/// One paletted canvas. Indices are row-major; `stride` may exceed `width`.
pub struct PalettedCanvas<'a> {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub indices: &'a [u8],
    pub palette: &'a [[u8; 4]],
}

struct DeltaState {
    prev: Vec<u8>,
    rgb: [u32; 256],
}

impl DeltaState {
    fn new() -> Self {
        Self {
            prev: Vec::new(),
            rgb: [0; 256],
        }
    }

    /// Returns the patch to encode: the full frame on the first call, otherwise
    /// the changed rectangle (or a 1x1 keep when nothing changed).
    fn frame<'a>(&mut self, canvas: &PalettedCanvas<'a>) -> Patch<'a> {
        let w = canvas.width as usize;
        let h = canvas.height as usize;
        let stride = canvas.stride as usize;
        let first = self.prev.is_empty();
        if first {
            self.prev.resize(w * h, 0);
        }
        let mut rgb = [0_u32; 256];
        for (index, color) in canvas.palette.iter().enumerate().take(256) {
            rgb[index] = u32::from(color[0]) << 16 | u32::from(color[1]) << 8 | u32::from(color[2]);
        }
        let same_palette = rgb == self.rgb;
        let mut min_x = w;
        let mut min_y = h;
        let mut max_x = -1_isize;
        let mut max_y = -1_isize;
        for y in 0..h {
            let row = &canvas.indices[y * stride..y * stride + w];
            let prev = &mut self.prev[y * w..(y + 1) * w];
            if !first {
                if same_palette && prev == row {
                    continue;
                }
                // Bounds need only the first and last changed pixel. A pose
                // change touches both edges; walking the middle does not
                // move min_x or max_x.
                let mut left = 0;
                while left < w && self.rgb[usize::from(prev[left])] == rgb[usize::from(row[left])] {
                    left += 1;
                }
                if left < w {
                    let mut right = w - 1;
                    while right > left
                        && self.rgb[usize::from(prev[right])] == rgb[usize::from(row[right])]
                    {
                        right -= 1;
                    }
                    min_x = min_x.min(left);
                    min_y = min_y.min(y);
                    max_x = max_x.max(right as isize);
                    max_y = max_y.max(y as isize);
                }
            }
            prev.copy_from_slice(row);
        }
        self.rgb = rgb;
        if first {
            return Patch {
                left: 0,
                top: 0,
                width: canvas.width,
                height: canvas.height,
                indices: Cow::Borrowed(&canvas.indices[..h * stride]),
                stride: canvas.stride,
                palette: Cow::Borrowed(canvas.palette),
                full: true,
            };
        }
        if max_x < 0 {
            min_x = 0;
            min_y = 0;
            max_x = 0;
            max_y = 0;
        }
        let width = (max_x as usize + 1) - min_x;
        let height = (max_y as usize + 1) - min_y;
        if width == w && height == h && min_x == 0 && min_y == 0 {
            return Patch {
                left: 0,
                top: 0,
                width: canvas.width,
                height: canvas.height,
                indices: Cow::Borrowed(&canvas.indices[..h * stride]),
                stride: canvas.stride,
                palette: Cow::Borrowed(canvas.palette),
                full: true,
            };
        }
        let mut used = [false; 256];
        let mut lookup = [0_u8; 256];
        let mut palette = Vec::new();
        let mut indices = vec![0_u8; width * height];
        for y in 0..height {
            let src_y = min_y + y;
            let row = &canvas.indices[src_y * stride + min_x..src_y * stride + min_x + width];
            for (x, &index) in row.iter().enumerate() {
                if !used[index as usize] {
                    used[index as usize] = true;
                    lookup[index as usize] = palette.len() as u8;
                    palette.push(canvas.palette[index as usize]);
                }
                indices[y * width + x] = lookup[index as usize];
            }
        }
        Patch {
            left: min_x as u16,
            top: min_y as u16,
            width: width as u32,
            height: height as u32,
            indices: Cow::Owned(indices),
            stride: width as u32,
            palette: Cow::Owned(palette),
            full: false,
        }
    }
}

struct Patch<'a> {
    left: u16,
    top: u16,
    width: u32,
    height: u32,
    indices: Cow<'a, [u8]>,
    stride: u32,
    palette: Cow<'a, [[u8; 4]]>,
    full: bool,
}

/// Encode successive opaque canvases. When `paint` is set and there is more
/// than one frame, changed rectangles use disposal mode 1. `paint == None`
/// is not this function's job; callers keep the existing encoder for that path.
pub fn encode_opaque_overlay(
    frames: &[PalettedCanvas<'_>],
    delays: &[u16],
    mut paint: Option<&mut dyn FnMut(&mut [u8], &mut [[u8; 4]])>,
) -> Result<Vec<u8>, String> {
    if frames.is_empty() {
        return Err("GIF encoding requires at least one frame".into());
    }
    if delays.len() != frames.len() {
        return Err("GIF encoding requires one delay per frame".into());
    }
    let width = frames[0].width;
    let height = frames[0].height;
    if width == 0 || height == 0 || width > 65535 || height > 65535 {
        return Err("GIF canvas dimensions must be between 1 and 65535".into());
    }
    let retain = paint.is_some() && frames.len() > 1;
    let mut deltas = DeltaState::new();
    let mut output = Vec::new();
    let mut global: Option<Vec<[u8; 4]>> = None;
    for (index, frame) in frames.iter().enumerate() {
        if frame.width != width || frame.height != height {
            return Err(format!(
                "GIF frame {index} overlay changed the canvas dimensions"
            ));
        }
        let mut indices = frame.indices.to_vec();
        let mut palette = frame.palette.to_vec();
        if let Some(paint) = paint.as_mut() {
            paint(&mut indices, &mut palette);
        }
        let canvas = PalettedCanvas {
            width,
            height,
            stride: frame.stride,
            indices: &indices,
            palette: &palette,
        };
        let patch = if retain {
            deltas.frame(&canvas)
        } else {
            Patch {
                left: 0,
                top: 0,
                width,
                height,
                indices: Cow::Owned(indices),
                stride: frame.stride,
                palette: Cow::Owned(palette),
                full: true,
            }
        };
        if global.is_none() {
            global = Some(patch.palette.to_vec());
            write_header(
                &mut output,
                width,
                height,
                global.as_ref().unwrap(),
                frames.len() > 1,
            );
        }
        let local = if patch.full && index == 0 {
            None
        } else if palettes_match(global.as_ref().unwrap(), patch.palette.as_ref()) {
            None
        } else {
            Some(patch.palette.as_ref())
        };
        let global_size_code = palette_layout(global.as_ref().unwrap().len()).0;
        write_frame(
            &mut output,
            &patch,
            delays[index],
            retain,
            local,
            global_size_code,
        );
    }
    output.push(0x3b);
    Ok(output)
}
/// Borrowed delta encoder for canvases that are already painted.
///
/// `encode_opaque_overlay` copies each frame so a paint callback can mutate
/// it. Progress footers are painted first, so this path borrows the indices.
/// One frame matches the no-retain overlay: no loop extension, no disposal bit.
pub(crate) struct RetainedEncoder {
    deltas: DeltaState,
    output: Vec<u8>,
    global: Option<Vec<[u8; 4]>>,
    width: u32,
    height: u32,
    index: usize,
    frame_count: usize,
    retain: bool,
}

impl RetainedEncoder {
    pub(crate) fn new(width: u32, height: u32, frame_count: usize) -> Result<Self, String> {
        if frame_count == 0 {
            return Err("GIF encoding requires at least one frame".into());
        }
        if width == 0 || height == 0 || width > 65535 || height > 65535 {
            return Err("GIF canvas dimensions must be between 1 and 65535".into());
        }
        Ok(Self {
            deltas: DeltaState::new(),
            output: Vec::new(),
            global: None,
            width,
            height,
            index: 0,
            frame_count,
            retain: frame_count > 1,
        })
    }

    pub(crate) fn push(&mut self, canvas: &PalettedCanvas<'_>, delay: u16) -> Result<(), String> {
        if self.index >= self.frame_count {
            return Err("GIF encoding received more frames than declared".into());
        }
        if canvas.width != self.width || canvas.height != self.height {
            return Err(format!(
                "GIF frame {} overlay changed the canvas dimensions",
                self.index
            ));
        }
        let patch = if self.retain {
            self.deltas.frame(canvas)
        } else {
            Patch {
                left: 0,
                top: 0,
                width: self.width,
                height: self.height,
                indices: Cow::Borrowed(canvas.indices),
                stride: canvas.stride,
                palette: Cow::Borrowed(canvas.palette),
                full: true,
            }
        };
        if self.global.is_none() {
            self.global = Some(patch.palette.to_vec());
            write_header(
                &mut self.output,
                self.width,
                self.height,
                self.global.as_ref().unwrap(),
                self.frame_count > 1,
            );
        }
        let global = self.global.as_ref().unwrap();
        let local = if patch.full && self.index == 0 {
            None
        } else if palettes_match(global, patch.palette.as_ref()) {
            None
        } else {
            Some(patch.palette.as_ref())
        };
        let global_size_code = palette_layout(global.len()).0;
        write_frame(
            &mut self.output,
            &patch,
            delay,
            self.retain,
            local,
            global_size_code,
        );
        self.index += 1;
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<Vec<u8>, String> {
        if self.index != self.frame_count {
            return Err("GIF encoding did not receive every declared frame".into());
        }
        self.output.push(0x3b);
        Ok(self.output)
    }
}

fn palettes_match(global: &[[u8; 4]], local: &[[u8; 4]]) -> bool {
    if local.len() > global.len() {
        return false;
    }
    local
        .iter()
        .zip(global)
        .all(|(left, right)| left[..3] == right[..3])
}

fn palette_layout(length: usize) -> (u8, usize) {
    let mut entries = 2;
    let mut size_code = 0_u8;
    while entries < length.max(1) {
        entries <<= 1;
        size_code += 1;
    }
    (size_code, entries)
}

fn write_header(
    output: &mut Vec<u8>,
    width: u32,
    height: u32,
    palette: &[[u8; 4]],
    loop_forever: bool,
) {
    output.extend_from_slice(b"GIF89a");
    output.extend_from_slice(&(width as u16).to_le_bytes());
    output.extend_from_slice(&(height as u16).to_le_bytes());
    let (size_code, entries) = palette_layout(palette.len());
    output.push(0x80 | size_code);
    output.push(0);
    output.push(0);
    write_palette(output, palette, entries);
    if loop_forever {
        output.extend_from_slice(&[0x21, 0xff, 0x0b]);
        output.extend_from_slice(b"NETSCAPE2.0");
        output.extend_from_slice(&[0x03, 0x01, 0x00, 0x00, 0x00]);
    }
}

fn write_palette(output: &mut Vec<u8>, palette: &[[u8; 4]], entries: usize) {
    for index in 0..entries {
        let color = palette.get(index).copied().unwrap_or([0, 0, 0, 255]);
        output.extend_from_slice(&color[..3]);
    }
}

fn write_frame(
    output: &mut Vec<u8>,
    patch: &Patch<'_>,
    delay: u16,
    retain: bool,
    local: Option<&[[u8; 4]]>,
    global_size_code: u8,
) {
    if delay > 0 || retain {
        let mut control = [0x21, 0xf9, 0x04, 0, 0, 0, 0, 0];
        if retain {
            control[3] = 1 << 2;
        }
        control[4..6].copy_from_slice(&delay.to_le_bytes());
        output.extend_from_slice(&control);
    }
    let (size_code, entries) = palette_layout(local.map(<[[u8; 4]]>::len).unwrap_or(0).max(1));
    let mut descriptor = [0_u8; 10];
    descriptor[0] = 0x2c;
    if retain {
        descriptor[1..3].copy_from_slice(&patch.left.to_le_bytes());
        descriptor[3..5].copy_from_slice(&patch.top.to_le_bytes());
    }
    descriptor[5..7].copy_from_slice(&(patch.width as u16).to_le_bytes());
    descriptor[7..9].copy_from_slice(&(patch.height as u16).to_le_bytes());
    if local.is_some() {
        descriptor[9] = 0x80 | size_code;
    }
    output.extend_from_slice(&descriptor);
    let table = if let Some(local) = local {
        write_palette(output, local, entries);
        local
    } else {
        &[]
    };
    let literal_width = if local.is_some() {
        (size_code + 1).max(2)
    } else {
        // image/gif writeImageBlock uses the global table's packed exponent.
        (global_size_code + 1).max(2)
    };
    let _ = table;
    output.push(literal_width);
    let compressed = if patch.stride == patch.width {
        lzw(&patch.indices, literal_width)
    } else {
        let mut packed = Vec::with_capacity(patch.width as usize * patch.height as usize);
        for y in 0..patch.height as usize {
            let start = y * patch.stride as usize;
            packed.extend_from_slice(&patch.indices[start..start + patch.width as usize]);
        }
        lzw(&packed, literal_width)
    };
    for chunk in compressed.chunks(255) {
        output.push(chunk.len() as u8);
        output.extend_from_slice(chunk);
    }
    output.push(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas<'a>(indices: &'a [u8], palette: &'a [[u8; 4]]) -> PalettedCanvas<'a> {
        PalettedCanvas {
            width: 4,
            height: 4,
            stride: 4,
            indices,
            palette,
        }
    }

    #[test]
    fn overlay_keeps_unchanged_pixels_and_the_authored_delay() {
        let white = [255, 255, 255, 255];
        let red = [255, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        let palette = [white, red, blue];
        let first = [0_u8; 16];
        let mut second = first;
        second[5] = 1;
        second[6] = 1;
        second[9] = 1;
        second[10] = 1;
        let third = second;
        let frames = [
            canvas(&first, &palette),
            canvas(&second, &palette),
            canvas(&third, &palette),
        ];
        let encoded =
            encode_opaque_overlay(&frames, &[10, 20, 30], Some(&mut |_indices, _palette| {}))
                .unwrap();
        let mut retained = RetainedEncoder::new(4, 4, frames.len()).unwrap();
        for (frame, delay) in frames.iter().zip([10_u16, 20, 30]) {
            retained.push(frame, delay).unwrap();
        }
        assert_eq!(retained.finish().unwrap(), encoded);
        let parsed = parse_gif(&encoded);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].disposal, 1);
        assert_eq!(parsed[0].delay, 10);
        assert_eq!((parsed[0].width, parsed[0].height), (4, 4));
        assert_eq!(parsed[1].disposal, 1);
        assert_eq!(parsed[1].delay, 20);
        assert_eq!(
            (
                parsed[1].left,
                parsed[1].top,
                parsed[1].width,
                parsed[1].height
            ),
            (1, 1, 2, 2)
        );
        assert_eq!(parsed[2].disposal, 1);
        assert_eq!(parsed[2].delay, 30);
        assert_eq!((parsed[2].width, parsed[2].height), (1, 1));
    }

    struct Parsed {
        left: u16,
        top: u16,
        width: u16,
        height: u16,
        delay: u16,
        disposal: u8,
    }

    fn parse_gif(data: &[u8]) -> Vec<Parsed> {
        assert!(data.starts_with(b"GIF89a"), "missing GIF header");
        let packed = data[10];
        let table = if packed & 0x80 != 0 {
            3 * (1 << ((packed & 7) + 1))
        } else {
            0
        };
        let mut index = 13 + table;
        let mut frames = Vec::new();
        while index < data.len() && data[index] != 0x3b {
            let mut delay = 0;
            let mut disposal = 0;
            if data[index] == 0x21 {
                if data[index + 1] == 0xff {
                    index += 2;
                    let block = data[index] as usize;
                    index += 1 + block;
                    while data[index] != 0 {
                        let n = data[index] as usize;
                        index += 1 + n;
                    }
                    index += 1;
                    continue;
                }
                if data[index + 1] == 0xf9 {
                    disposal = (data[index + 3] >> 2) & 7;
                    delay = u16::from_le_bytes([data[index + 4], data[index + 5]]);
                    index += 8;
                }
            }
            assert_eq!(data[index], 0x2c, "image descriptor");
            let left = u16::from_le_bytes([data[index + 1], data[index + 2]]);
            let top = u16::from_le_bytes([data[index + 3], data[index + 4]]);
            let width = u16::from_le_bytes([data[index + 5], data[index + 6]]);
            let height = u16::from_le_bytes([data[index + 7], data[index + 8]]);
            let local = data[index + 9];
            index += 10;
            if local & 0x80 != 0 {
                index += 3 * (1 << ((local & 7) + 1));
            }
            index += 1;
            while data[index] != 0 {
                let n = data[index] as usize;
                index += 1 + n;
            }
            index += 1;
            frames.push(Parsed {
                left,
                top,
                width,
                height,
                delay,
                disposal,
            });
        }
        frames
    }
}
