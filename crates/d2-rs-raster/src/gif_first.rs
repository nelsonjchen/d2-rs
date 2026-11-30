// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright 2011 The Go Authors. All rights reserved.
// Go image/gif/reader.go and compress/lzw/reader.go: see THIRD_PARTY_NOTICES.md.

use crate::pixels::Rect;

pub(crate) struct Frame<'a> {
    pub(crate) bounds: Rect,
    pub(crate) palette: &'a [u8],
    pub(crate) transparent: Option<u8>,
    pub(crate) interlaced: bool,
    pub(crate) indices: Vec<u8>,
}

fn read<'a>(input: &mut &'a [u8], length: usize, field: &str) -> Result<&'a [u8], String> {
    let (value, rest) = input
        .split_at_checked(length)
        .ok_or_else(|| format!("gif: {field}: unexpected EOF"))?;
    *input = rest;
    Ok(value)
}

fn color_table<'a>(data: &mut &'a [u8], packed: u8) -> Result<&'a [u8], String> {
    let size = if packed & 0x80 != 0 {
        3 * (2 << (packed & 7))
    } else {
        0
    };
    read(data, size, "reading color table")
}

fn sub_block<'a>(data: &mut &'a [u8], field: &str) -> Result<&'a [u8], String> {
    let size = read(data, 1, field)?[0];
    read(data, usize::from(size), field)
}

/// Read the first image descriptor and its samples from an admitted GIF.
pub(crate) fn decode(mut data: &[u8], canvas: Rect) -> Result<Frame<'_>, String> {
    let screen = read(&mut data, 13, "reading header")?;
    let global = color_table(&mut data, screen[10])?;
    let mut transparent = None;
    loop {
        match read(&mut data, 1, "reading frames")?[0] {
            0x2c => break,
            0x3b => return Err("gif: missing image data".into()),
            0x21 => {}
            marker => return Err(format!("gif: unknown block type: 0x{marker:02x}")),
        }
        match read(&mut data, 1, "reading extension")?[0] {
            0xf9 => {
                let control = read(&mut data, 6, "can't read graphic control")?;
                if control[0] != 4 {
                    return Err(format!(
                        "gif: invalid graphic control extension block size: {}",
                        control[0]
                    ));
                }
                if control[1] & 1 != 0 {
                    transparent = Some(control[4]);
                }
                if control[5] != 0 {
                    return Err(format!(
                        "gif: invalid graphic control extension block terminator: {}",
                        control[5]
                    ));
                }
                continue;
            }
            0x01 => {
                read(&mut data, 13, "reading extension")?;
            }
            0xff => {
                sub_block(&mut data, "reading extension")?;
            }
            0xfe => {}
            extension => return Err(format!("gif: unknown extension 0x{extension:02x}")),
        }
        while !sub_block(&mut data, "reading extension")?.is_empty() {}
    }

    let descriptor = read(&mut data, 9, "can't read image descriptor")?;
    let le16 = |offset| {
        i64::from(u16::from_le_bytes([
            descriptor[offset],
            descriptor[offset + 1],
        ]))
    };
    let (left, top, width, height) = (le16(0), le16(2), le16(4), le16(6));
    let bounds = Rect::new(left, top, left + width, top + height);
    if bounds.max.x > canvas.max.x || bounds.max.y > canvas.max.y {
        return Err("gif: frame bounds larger than image bounds".into());
    }
    let packed = descriptor[8];
    let local = color_table(&mut data, packed)?;
    let palette = if local.is_empty() { global } else { local };
    if palette.is_empty() {
        return Err("gif: no color table".into());
    }
    let literal_width = read(&mut data, 1, "reading image data")?[0];
    if !(2..=8).contains(&literal_width) {
        return Err(format!(
            "gif: pixel size in decode out of range: {literal_width}"
        ));
    }
    let indices = decode_lzw(data, literal_width, (width * height) as usize)?;
    Ok(Frame {
        bounds,
        palette,
        transparent,
        interlaced: packed & 0x40 != 0,
        indices,
    })
}

/// Read GIF's little-endian LZW codes across sub-blocks. Consume only the
/// bytes needed by each code so the termination check sees the same block
/// boundary as Go's byte reader.
fn decode_lzw(mut data: &[u8], literal_width: u8, count: usize) -> Result<Vec<u8>, String> {
    const TOO_MUCH: &str = "gif: too much image data";
    const INVALID_CODE: &str = "gif: reading image data: lzw: invalid code";
    const DICTIONARY_SIZE: usize = 1 << 12;

    let mut pixels = Vec::with_capacity(count);
    let mut prefixes = [0u16; DICTIONARY_SIZE];
    let mut suffixes = [0u8; DICTIONARY_SIZE];
    let mut reversed = [0u8; DICTIONARY_SIZE];
    let clear = 1usize << literal_width;
    let end = clear + 1;
    let mut high = end;
    let mut width = literal_width + 1;
    let mut last = None;
    let mut block: &[u8] = &[];
    let mut bits = 0u32;
    let mut bit_count = 0;
    'codes: loop {
        while bit_count < width {
            if block.is_empty() {
                block = sub_block(&mut data, "reading image data")?;
                if block.is_empty() {
                    // A complete frame may omit the explicit LZW end code.
                    break 'codes;
                }
            }
            bits |= u32::from(block[0]) << bit_count;
            bit_count += 8;
            block = &block[1..];
        }
        let code = (bits & ((1 << width) - 1)) as usize;
        bits >>= width;
        bit_count -= width;
        if code == clear {
            high = end;
            width = literal_width + 1;
            last = None;
            continue;
        }
        if code == end {
            if pixels.len() == count {
                let next = sub_block(&mut data, "reading image data")?;
                if !next.is_empty()
                    && (!block.is_empty()
                        || next.len() > 1
                        || !sub_block(&mut data, "reading image data")?.is_empty())
                {
                    return Err(TOO_MUCH.into());
                }
            }
            break;
        }
        let head = if code < clear {
            if pixels.len() == count {
                return Err(TOO_MUCH.into());
            }
            pixels.push(code as u8);
            code as u8
        } else {
            // The next free code expands to the previous word plus its head.
            let (mut prefix, repeat_head) = match (code.cmp(&high), last) {
                (std::cmp::Ordering::Less, _) => (code, false),
                (std::cmp::Ordering::Equal, Some(last)) => (last, true),
                (std::cmp::Ordering::Equal, None) if high == DICTIONARY_SIZE - 1 => (code, false),
                _ => return Err(INVALID_CODE.into()),
            };
            let mut length = 0;
            while prefix >= clear {
                reversed[length] = suffixes[prefix];
                length += 1;
                prefix = usize::from(prefixes[prefix]);
            }
            if length + 1 + usize::from(repeat_head) > count - pixels.len() {
                return Err(TOO_MUCH.into());
            }
            pixels.push(prefix as u8);
            pixels.extend(reversed[..length].iter().rev().copied());
            if repeat_head {
                pixels.push(prefix as u8);
            }
            prefix as u8
        };
        if let Some(previous) = last {
            prefixes[high] = previous as u16;
            suffixes[high] = head;
        }
        last = Some(code);
        high += 1;
        if high == 1 << width {
            if width == 12 {
                high -= 1;
                last = None;
            } else {
                width += 1;
            }
        }
    }
    if pixels.len() != count {
        return Err("gif: not enough image data".into());
    }
    Ok(pixels)
}
