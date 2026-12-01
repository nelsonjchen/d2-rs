// SPDX-License-Identifier: MPL-2.0
//! Port of D2 v0.10.1 `lib/font/woff2.go` and `lib/font/woff2_glyf.go`.
//!
//! `SubsetWOFF2` subsets with the compact TrueType cutter, then wraps that
//! SFNT in a WOFF2 container. Glyf and loca use the WOFF2 5.1 transforms when
//! the outline data is supported; otherwise those tables stay untransformed.
//! The transformed streams are compressed with `brotli.EncodeFast`.

use crate::brotli_fast::encode_fast;
use crate::subset_font::compact_cut_font;
use crate::woff::Sfnt2WoffError;

const WOFF2_TAGS: &[(&[u8; 4], u8)] = &[
    (b"cmap", 0),
    (b"head", 1),
    (b"hhea", 2),
    (b"hmtx", 3),
    (b"maxp", 4),
    (b"name", 5),
    (b"OS/2", 6),
    (b"post", 7),
    (b"cvt ", 8),
    (b"fpgm", 9),
    (b"glyf", 0xca),
    (b"loca", 0xcb),
    (b"prep", 12),
    (b"gasp", 17),
];

/// `SubsetWOFF2`. `bundled` is `bundledfont.Is(face)`: pointer identity of a
/// static bundled face, not a content compare.
pub(crate) fn subset_woff2(
    face: &[u8],
    chars: &str,
    bundled: bool,
) -> Result<Vec<u8>, Sfnt2WoffError> {
    match face.get(..4) {
        Some(b"\0\x01\0\0" | b"true") => {}
        _ => return Err(Sfnt2WoffError::Malformed),
    }
    let subset = compact_cut_font(face, chars, bundled).ok_or(Sfnt2WoffError::Malformed)?;
    Ok(encode_woff2(&subset))
}

fn woff2_tag(tag: &[u8; 4]) -> u8 {
    WOFF2_TAGS
        .iter()
        .find(|(known, _)| *known == tag)
        .map(|(_, encoded)| *encoded)
        .unwrap_or(63)
}

/// `encodeWOFF2`. Reads the validated directory assembled by the subsetter.
fn encode_woff2(subset: &[u8]) -> Vec<u8> {
    let tables = u16::from_be_bytes([subset[4], subset[5]]) as usize;
    let mut output = vec![0_u8; 48];
    output[..4].copy_from_slice(b"wOF2");
    output[4..8].copy_from_slice(&subset[..4]);
    output[12..14].copy_from_slice(&(tables as u16).to_be_bytes());
    output[16..20].copy_from_slice(&(subset.len() as u32).to_be_bytes());

    let mut ordered: Vec<[u8; 4]> = Vec::with_capacity(tables);
    let mut input: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(tables);
    for i in 0..tables {
        let entry = 12 + i * 16;
        let mut tag = [0_u8; 4];
        tag.copy_from_slice(&subset[entry..entry + 4]);
        let offset = u32::from_be_bytes(subset[entry + 8..entry + 12].try_into().unwrap()) as usize;
        let length =
            u32::from_be_bytes(subset[entry + 12..entry + 16].try_into().unwrap()) as usize;
        let table = subset[offset..offset + length].to_vec();
        if &tag != b"loca" {
            ordered.push(tag);
            if &tag == b"glyf" {
                // Keep loca immediately after glyf at its original position.
                ordered.push(*b"loca");
            }
        }
        input.push((tag, table));
    }

    let head_index = input
        .iter()
        .position(|(tag, _)| tag == b"head")
        .expect("head");
    let index_format = {
        let head = &mut input[head_index].1;
        output[24..28].copy_from_slice(&head[4..8]);
        let flags = u16::from_be_bytes([head[16], head[17]]) | (1 << 11);
        head[16..18].copy_from_slice(&flags.to_be_bytes());
        u16::from_be_bytes([head[50], head[51]]) as i32
    };

    let glyf = table_bytes(&input, b"glyf");
    let loca = table_bytes(&input, b"loca");
    let glyphs = u16::from_be_bytes([
        input
            .iter()
            .find(|(tag, _)| tag == b"maxp")
            .expect("maxp")
            .1[4],
        input.iter().find(|(tag, _)| tag == b"maxp").unwrap().1[5],
    ]) as i32;
    let transformed = transform_glyphs(glyf, loca, glyphs, index_format);

    let mut data = Vec::with_capacity(subset.len());
    for tag in &ordered {
        let table = table_bytes(&input, tag);
        let mut encoded = woff2_tag(tag);
        let is_transformed = transformed.is_some() && (tag == b"glyf" || tag == b"loca");
        if is_transformed {
            encoded &= 63;
        }
        output.push(encoded);
        if encoded == 63 {
            output.extend_from_slice(tag);
        }
        let mut original_length = table.len() as u32;
        if is_transformed && tag == b"glyf" {
            let glyf_length = transformed.as_ref().unwrap().1;
            let old_padded = (original_length + 3) & !3;
            let sfnt_size = subset.len() as u32 - old_padded + glyf_length;
            output[16..20].copy_from_slice(&sfnt_size.to_be_bytes());
            original_length = glyf_length;
        }
        append_base128(&mut output, original_length);
        let payload: &[u8] = if is_transformed {
            let bytes = if tag == b"glyf" {
                transformed.as_ref().unwrap().0.as_slice()
            } else {
                &[]
            };
            append_base128(&mut output, bytes.len() as u32);
            bytes
        } else {
            table
        };
        data.extend_from_slice(payload);
    }

    let compressed = encode_fast(&data);
    output[20..24].copy_from_slice(&(compressed.len() as u32).to_be_bytes());
    output.extend_from_slice(&compressed);
    while !output.len().is_multiple_of(4) {
        output.push(0);
    }
    let total = output.len() as u32;
    output[8..12].copy_from_slice(&total.to_be_bytes());
    output
}

fn table_bytes<'a>(input: &'a [([u8; 4], Vec<u8>)], tag: &[u8; 4]) -> &'a [u8] {
    input
        .iter()
        .find(|(known, _)| known == tag)
        .map(|(_, bytes)| bytes.as_slice())
        .unwrap_or(&[])
}

fn append_base128(dst: &mut Vec<u8>, mut n: u32) {
    let mut encoded = [0_u8; 5];
    let mut i = encoded.len() - 1;
    encoded[i] = (n & 0x7f) as u8;
    n >>= 7;
    while n != 0 {
        i -= 1;
        encoded[i] = ((n & 0x7f) as u8) | 0x80;
        n >>= 7;
    }
    dst.extend_from_slice(&encoded[i..]);
}

struct Woff2Glyphs {
    contours: Vec<u8>,
    points: Vec<u8>,
    flags: Vec<u8>,
    coordinates: Vec<u8>,
    components: Vec<u8>,
    bounds: Vec<u8>,
    instructions: Vec<u8>,
    explicit_bounds: Vec<u8>,
    overlaps: Vec<u8>,
}

/// `transformGlyphs`. `None` keeps glyf and loca untransformed.
fn transform_glyphs(
    glyf: &[u8],
    loca: &[u8],
    glyphs: i32,
    index_format: i32,
) -> Option<(Vec<u8>, u32)> {
    if index_format != 0 && index_format != 1 {
        return None;
    }
    let glyphs = glyphs as usize;
    let offsets = parse_loca(loca, glyphs, index_format == 1)?;
    let mut s = Woff2Glyphs {
        contours: Vec::new(),
        points: Vec::new(),
        flags: Vec::new(),
        coordinates: Vec::new(),
        components: Vec::new(),
        bounds: Vec::new(),
        instructions: Vec::new(),
        explicit_bounds: vec![0; 4 * glyphs.div_ceil(32)],
        overlaps: vec![0; glyphs.div_ceil(8)],
    };
    let mut original_length: u64 = 0;
    for i in 0..glyphs {
        let start = offsets[i] as usize;
        let end = offsets[i + 1] as usize;
        if end < start || end > glyf.len() {
            return None;
        }
        original_length += ((end - start) as u64 + 3) & !3;
        if !s.glyph(i, &glyf[start..end]) {
            return None;
        }
    }
    if original_length > 0xffff_ffff || (index_format == 0 && original_length > 2 * 0xffff) {
        return None;
    }
    let overlap = s.overlaps.iter().any(|v| *v != 0);
    let bounds_stream = {
        let mut combined = s.explicit_bounds.clone();
        combined.extend_from_slice(&s.bounds);
        combined
    };
    let streams: [&[u8]; 7] = [
        &s.contours,
        &s.points,
        &s.flags,
        &s.coordinates,
        &s.components,
        &bounds_stream,
        &s.instructions,
    ];
    let mut result = vec![0_u8; 36];
    if overlap {
        result[2..4].copy_from_slice(&1_u16.to_be_bytes());
    }
    result[4..6].copy_from_slice(&(glyphs as u16).to_be_bytes());
    result[6..8].copy_from_slice(&(index_format as u16).to_be_bytes());
    for (i, stream) in streams.iter().enumerate() {
        let at = 8 + i * 4;
        result[at..at + 4].copy_from_slice(&(stream.len() as u32).to_be_bytes());
    }
    for stream in streams {
        result.extend_from_slice(stream);
    }
    if overlap {
        result.extend_from_slice(&s.overlaps);
    }
    Some((result, original_length as u32))
}

impl Woff2Glyphs {
    fn glyph(&mut self, i: usize, raw: &[u8]) -> bool {
        if raw.is_empty() {
            self.contours.extend_from_slice(&0_u16.to_be_bytes());
            return true;
        }
        if raw.len() < 10 {
            return false;
        }
        let n = i16::from_be_bytes([raw[0], raw[1]]);
        self.contours.extend_from_slice(&raw[..2]);
        let mask = 0x80_u8 >> (i % 8);
        let explicit = match n {
            1.. => {
                let Ok(explicit) = self.simple_glyph(i, raw, n as usize, mask) else {
                    return false;
                };
                explicit
            }
            -1 => {
                let data = &raw[10..];
                let Some((length, has_instructions)) = composite_length(data) else {
                    return false;
                };
                self.components.extend_from_slice(&data[..length]);
                if has_instructions {
                    let code = &data[length..];
                    if code.len() < 2 {
                        return false;
                    }
                    let n_inst = u16::from_be_bytes([code[0], code[1]]) as usize;
                    if n_inst > code.len() - 2 {
                        return false;
                    }
                    self.add_instructions(&code[2..2 + n_inst]);
                }
                true
            }
            _ => return false,
        };
        if explicit {
            self.explicit_bounds[i / 8] |= mask;
            self.bounds.extend_from_slice(&raw[2..10]);
        }
        true
    }

    fn simple_glyph(&mut self, i: usize, raw: &[u8], n: usize, mask: u8) -> Result<bool, ()> {
        let g = parse_simple_glyph(&raw[10..], n).ok_or(())?;
        if g.points.is_empty() {
            return Err(());
        }
        let mut count = 0_i32;
        for endpoint in &g.end_pts {
            let next = i32::from(*endpoint) + 1;
            if next <= count || next - count > 65535 {
                return Err(());
            }
            append255(&mut self.points, (next - count) as usize);
            count = next;
        }
        if g.points[0].flag & 0x40 != 0 {
            self.overlaps[i / 8] |= mask;
        }
        let mut xmin = g.points[0].x;
        let mut ymin = g.points[0].y;
        let mut xmax = xmin;
        let mut ymax = ymin;
        let mut x = 0_i32;
        let mut y = 0_i32;
        for point in &g.points {
            if point.flag & 0x80 != 0 {
                return Err(());
            }
            let dx = i32::from(point.x) - x;
            let dy = i32::from(point.y) - y;
            if !(-32768..=32767).contains(&dx) || !(-32768..=32767).contains(&dy) {
                return Err(());
            }
            self.triplet(dx, dy, point.flag & 1 != 0);
            x = i32::from(point.x);
            y = i32::from(point.y);
            xmin = xmin.min(point.x);
            ymin = ymin.min(point.y);
            xmax = xmax.max(point.x);
            ymax = ymax.max(point.y);
        }
        let explicit = i16::from_be_bytes([raw[2], raw[3]]) != xmin
            || i16::from_be_bytes([raw[4], raw[5]]) != ymin
            || i16::from_be_bytes([raw[6], raw[7]]) != xmax
            || i16::from_be_bytes([raw[8], raw[9]]) != ymax;
        self.add_instructions(&g.instructions);
        Ok(explicit)
    }

    fn add_instructions(&mut self, code: &[u8]) {
        append255(&mut self.coordinates, code.len());
        self.instructions.extend_from_slice(code);
    }

    fn triplet(&mut self, mut x: i32, mut y: i32, on_curve: bool) {
        let mut x_sign = 1_i32;
        let mut y_sign = 1_i32;
        if x < 0 {
            x = -x;
            x_sign = 0;
        }
        if y < 0 {
            y = -y;
            y_sign = 0;
        }
        let sign = x_sign | (y_sign << 1);
        let flag = match () {
            _ if x == 0 && y < 1280 => {
                let flag = (y >> 8) * 2 + y_sign;
                self.coordinates.push(y as u8);
                flag
            }
            _ if y == 0 && x < 1280 => {
                let flag = 10 + (x >> 8) * 2 + x_sign;
                self.coordinates.push(x as u8);
                flag
            }
            _ if x < 65 && y < 65 => {
                let flag = 20 + ((x - 1) & 0x30) + (((y - 1) & 0x30) >> 2) + sign;
                self.coordinates
                    .push((((x - 1) << 4) | ((y - 1) & 15)) as u8);
                flag
            }
            _ if x < 769 && y < 769 => {
                let flag = 84 + 12 * ((x - 1) >> 8) + 4 * ((y - 1) >> 8) + sign;
                self.coordinates.push((x - 1) as u8);
                self.coordinates.push((y - 1) as u8);
                flag
            }
            _ if x < 4096 && y < 4096 => {
                let flag = 120 + sign;
                self.coordinates.push((x >> 4) as u8);
                self.coordinates.push((((x & 15) << 4) | (y >> 8)) as u8);
                self.coordinates.push(y as u8);
                flag
            }
            _ => {
                let flag = 124 + sign;
                self.coordinates.push((x >> 8) as u8);
                self.coordinates.push(x as u8);
                self.coordinates.push((y >> 8) as u8);
                self.coordinates.push(y as u8);
                flag
            }
        };
        let flag = if on_curve { flag } else { flag | 0x80 };
        self.flags.push(flag as u8);
    }
}

fn composite_length(data: &[u8]) -> Option<(usize, bool)> {
    let mut pos = 0_usize;
    let mut has_instructions = false;
    while data.len() - pos >= 4 {
        let flags = u16::from_be_bytes([data[pos], data[pos + 1]]);
        if flags & 0x0100 != 0 {
            has_instructions = true;
        }
        pos += 6;
        if flags & 0x0001 != 0 {
            pos += 2;
        }
        if flags & 0x0008 != 0 {
            pos += 2;
        } else if flags & 0x0040 != 0 {
            pos += 4;
        } else if flags & 0x0080 != 0 {
            pos += 8;
        }
        if pos > data.len() {
            return None;
        }
        if flags & 0x0020 == 0 {
            return Some((pos, has_instructions));
        }
    }
    None
}

fn append255(dst: &mut Vec<u8>, v: usize) {
    match v {
        0..=252 => dst.push(v as u8),
        253..=505 => {
            dst.push(255);
            dst.push((v - 253) as u8);
        }
        506..=761 => {
            dst.push(254);
            dst.push((v - 506) as u8);
        }
        _ => {
            dst.push(253);
            dst.push((v >> 8) as u8);
            dst.push(v as u8);
        }
    }
}

fn parse_loca(src: &[u8], num_glyphs: usize, is_long: bool) -> Option<Vec<u32>> {
    let size = if is_long {
        (num_glyphs + 1) * 4
    } else {
        (num_glyphs + 1) * 2
    };
    if src.len() < size {
        return None;
    }
    let mut out = vec![0_u32; num_glyphs + 1];
    if is_long {
        for (i, slot) in out.iter_mut().enumerate() {
            let at = 4 * i;
            *slot = u32::from_be_bytes(src[at..at + 4].try_into().unwrap());
        }
    } else {
        for (i, slot) in out.iter_mut().enumerate() {
            let at = 2 * i;
            *slot = 2 * u32::from(u16::from_be_bytes(src[at..at + 2].try_into().unwrap()));
        }
    }
    Some(out)
}

struct SimpleGlyph {
    end_pts: Vec<u16>,
    instructions: Vec<u8>,
    points: Vec<ContourPoint>,
}

#[derive(Clone, Copy)]
struct ContourPoint {
    flag: u8,
    x: i16,
    y: i16,
}

/// `tables.ParseSimpleGlyph` plus `parsePoints` from go-text/typesetting v0.3.4.
fn parse_simple_glyph(src: &[u8], end_pts_count: usize) -> Option<SimpleGlyph> {
    if src.len() < end_pts_count * 2 {
        return None;
    }
    let mut end_pts = Vec::with_capacity(end_pts_count);
    for i in 0..end_pts_count {
        let at = i * 2;
        end_pts.push(u16::from_be_bytes([src[at], src[at + 1]]));
    }
    let mut n = end_pts_count * 2;
    if src.len() < n + 2 {
        return None;
    }
    let instruction_len = u16::from_be_bytes([src[n], src[n + 1]]) as usize;
    n += 2;
    if src.len() < n + instruction_len {
        return None;
    }
    let instructions = src[n..n + instruction_len].to_vec();
    n += instruction_len;
    let points = parse_points(&src[n..], &end_pts)?;
    Some(SimpleGlyph {
        end_pts,
        instructions,
        points,
    })
}

const X_SHORT: u8 = 0x02;
const X_SAME: u8 = 0x10;
const Y_SHORT: u8 = 0x04;
const Y_SAME: u8 = 0x20;
const REPEAT_FLAG: u8 = 0x08;

fn parse_points(src: &[u8], end_pts: &[u16]) -> Option<Vec<ContourPoint>> {
    if end_pts.is_empty() {
        return Some(Vec::new());
    }
    let num_points = usize::from(end_pts[end_pts.len() - 1]) + 1;
    let mut points = vec![
        ContourPoint {
            flag: 0,
            x: 0,
            y: 0,
        };
        num_points
    ];
    let mut coordinates_x = 0_usize;
    let mut coordinates_y = 0_usize;
    let mut cursor = 0_usize;
    let mut i = 0_usize;
    while i < num_points {
        if src.len() <= cursor {
            return None;
        }
        let flag = src[cursor];
        points[i].flag = flag;
        cursor += 1;
        let mut local_x = 0_usize;
        let mut local_y = 0_usize;
        if flag & X_SHORT != 0 {
            local_x = 1;
        } else if flag & X_SAME == 0 {
            local_x = 2;
        }
        if flag & Y_SHORT != 0 {
            local_y = 1;
        } else if flag & Y_SAME == 0 {
            local_y = 2;
        }
        if flag & REPEAT_FLAG != 0 {
            if src.len() <= cursor {
                return None;
            }
            let mut repeat = src[cursor] as usize;
            cursor += 1;
            if i + repeat + 1 > num_points {
                repeat = num_points - i - 1;
            }
            for point in &mut points[i + 1..i + repeat + 1] {
                point.flag = flag;
            }
            i += repeat;
            local_x += repeat * local_x;
            local_y += repeat * local_y;
        }
        coordinates_x += local_x;
        coordinates_y += local_y;
        i += 1;
    }
    let src = &src[cursor..];
    let expected = coordinates_x + coordinates_y;
    if src.len() < expected {
        return None;
    }
    let data_x = &src[..coordinates_x];
    let data_y = &src[coordinates_x..expected];
    let mut pos_x = 0_usize;
    let mut pos_y = 0_usize;
    let mut vx = 0_i16;
    let mut vy = 0_i16;
    for point in &mut points {
        let (next_x, dx) = read_contour_point(point.flag, data_x, pos_x, X_SHORT, X_SAME);
        pos_x = next_x;
        vx = vx.wrapping_add(dx);
        point.x = vx;
        let (next_y, dy) = read_contour_point(point.flag, data_y, pos_y, Y_SHORT, Y_SAME);
        pos_y = next_y;
        vy = vy.wrapping_add(dy);
        point.y = vy;
    }
    Some(points)
}

fn read_contour_point(
    flag: u8,
    data: &[u8],
    mut pos: usize,
    short_flag: u8,
    same_flag: u8,
) -> (usize, i16) {
    let v = if flag & short_flag != 0 {
        let val = data[pos];
        pos += 1;
        if flag & same_flag != 0 {
            i16::from(val)
        } else {
            -i16::from(val)
        }
    } else if flag & same_flag == 0 {
        let val = i16::from_be_bytes([data[pos], data[pos + 1]]);
        pos += 2;
        val
    } else {
        0
    };
    (pos, v)
}
