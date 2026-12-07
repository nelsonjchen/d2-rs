// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
//! D2 lib/xgif palette selection, dithering and canvas normalization.
//! Median cut follows Eric Pauley's go-quantize (ae555eb2afa4), quantize/
//! {mediancut,bucket}.go. See THIRD_PARTY_NOTICES.md for its BSD notice.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasherDefault, Hasher};

/// A multiply-rotate hasher for the quantizer's small integer keys (slot
/// numbers and dithered colors). These maps are private memo tables whose
/// iteration order is never observed, so only speed depends on the hash.
#[derive(Default)]
struct KeyHasher(u64);

impl Hasher for KeyHasher {
    fn write(&mut self, bytes: &[u8]) {
        let (words, tail) = bytes.as_chunks::<8>();
        for word in words {
            self.write_u64(u64::from_le_bytes(*word));
        }
        for &byte in tail {
            self.write_u64(u64::from(byte));
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

type KeyMap<K, V> = HashMap<K, V, BuildHasherDefault<KeyHasher>>;

#[derive(Clone, Copy, Default)]
struct Color {
    rgba: [u8; 4],
    count: u32,
}

fn split(colors: &mut [Color]) -> usize {
    let mut minimum = [255; 3];
    let mut maximum = [0; 3];
    let mut counts = [[0_u64; 256]; 3];
    let mut total = 0_u64;
    for color in colors.iter() {
        for axis in 0..3 {
            let channel = color.rgba[axis];
            minimum[axis] = minimum[axis].min(channel);
            maximum[axis] = maximum[axis].max(channel);
            counts[axis][usize::from(channel)] += u64::from(color.count);
        }
        total += u64::from(color.count);
    }
    let span = std::array::from_fn::<_, 3, _>(|axis| maximum[axis] - minimum[axis]);
    let axis = if span[0] > span[1] && span[0] > span[2] {
        0
    } else if span[1] > span[2] {
        1
    } else {
        2
    };
    let mut accumulated = 0;
    let mut median = 0;
    for (index, count) in counts[axis].iter().enumerate() {
        median = index as u8;
        if accumulated > total / 2 || accumulated + count == total {
            break;
        }
        accumulated += count;
    }
    let (mut left, mut right) = (0, colors.len() - 1);
    while left < right {
        colors.swap(left, right);
        while colors[left].rgba[axis] < median && left < right {
            left += 1;
        }
        while colors[right].rgba[axis] >= median && left < right {
            right -= 1;
        }
    }
    left.clamp(1, colors.len() - 1)
}

/// go-quantize's default median-cut palette for premultiplied RGBA samples.
/// Shared with the isometric encoder, which supplies its own indexing policy.
pub fn palette(pixels: &[u8]) -> Vec<[u8; 4]> {
    if pixels.is_empty() {
        return Vec::new();
    }
    // buildBucket's slots, including collision probes and ascending slot
    // traversal, determine the first mode on ties. Store occupied slots only.
    let table_size = pixels.len() / 2;
    // Occupied slots map to entries of `slots`. A slot never empties or
    // changes color once filled, so a color's probe sequence always ends at
    // the slot it was first stored in: the direct-mapped memo of each color's
    // entry (and the previous pixel's) only skips repeated probing. Memo hits
    // are confirmed by color, so stale or unset memo entries are harmless.
    let mut occupied = KeyMap::<usize, u32>::default();
    let mut slots = Vec::<(usize, Color)>::new();
    const MEMO_BITS: u32 = 8;
    let mut memo = [u32::MAX; 1 << MEMO_BITS];
    let mut previous = usize::MAX;
    for &rgba in pixels.as_chunks::<4>().0 {
        if let Some((_, color)) = slots.get_mut(previous)
            && color.rgba == rgba
        {
            color.count += 1;
            continue;
        }
        let key = u32::from_le_bytes(rgba);
        let memo_slot = (key.wrapping_mul(0x9e37_79b1) >> (32 - MEMO_BITS)) as usize;
        let remembered = memo[memo_slot] as usize;
        if let Some((_, color)) = slots.get_mut(remembered)
            && color.rgba == rgba
        {
            color.count += 1;
            previous = remembered;
            continue;
        }
        let mut probe =
            usize::from(rgba[0]) << 16 | usize::from(rgba[1]) << 8 | usize::from(rgba[2]);
        let mut step = 1;
        let entry = loop {
            let slot = probe % table_size;
            match occupied.entry(slot) {
                std::collections::hash_map::Entry::Vacant(vacant) => {
                    vacant.insert(slots.len() as u32);
                    slots.push((slot, Color { rgba, count: 1 }));
                    break slots.len() - 1;
                }
                std::collections::hash_map::Entry::Occupied(filled) => {
                    let entry = *filled.get() as usize;
                    if slots[entry].1.rgba == rgba {
                        slots[entry].1.count += 1;
                        break entry;
                    }
                }
            }
            probe += 1 + step;
            step += 1;
        };
        memo[memo_slot] = entry as u32;
        previous = entry;
    }
    // Ascending slot order, as buildBucket traverses its table.
    slots.sort_unstable_by_key(|&(slot, _)| slot);
    let mut colors = slots
        .into_iter()
        .map(|(_, color)| color)
        .collect::<Vec<_>>();
    // One bucket holding every color, as go-quantize starts.
    #[allow(clippy::single_range_in_vec_init)]
    let mut buckets = VecDeque::from([0..colors.len()]);
    while buckets.len() < 256 && buckets.len() < colors.len() {
        let range = buckets.pop_front().unwrap();
        if range.len() < 2 {
            buckets.push_back(range);
            continue;
        }
        let middle = range.start
            + if range.len() == 2 {
                1
            } else {
                split(&mut colors[range.clone()])
            };
        buckets.push_back(range.start..middle);
        buckets.push_back(middle..range.end);
    }
    buckets
        .into_iter()
        .map(|range| {
            let mut best = Color::default();
            for color in &colors[range] {
                if color.count > best.count {
                    best = *color;
                }
            }
            best.rgba
        })
        .collect()
}

/// draw.Palette.Index under xgif's metric: the first palette entry with the
/// least sum over `dimensions` channels of (difference^2 >> 2). Terms only
/// grow the sum, so an entry is dropped once its partial sum reaches the best
/// so far, which it could then no longer replace. No sum can wrap: four terms
/// of at most 0xffff^2 >> 2 fit in u32.
fn nearest(channels: &[[i32; 4]], dimensions: usize, target: [i32; 4]) -> u8 {
    let mut best = (u32::MAX, 0);
    'colors: for (index, color) in channels.iter().enumerate() {
        let mut distance = 0_u32;
        for axis in 0..dimensions {
            let difference = (target[axis] - color[axis]) as u32;
            distance += difference.wrapping_mul(difference) >> 2;
            if distance >= best.0 {
                continue 'colors;
            }
        }
        best = (distance, index as u8);
    }
    best.1
}

#[derive(Clone, Copy)]
struct PaletteNode {
    channels: [i32; 4],
    index: u8,
    axis: usize,
    left: i16,
    right: i16,
}

/// lib/xgif/xgif.go paletteTree: balanced RGB search with Palette.Index's
/// first-entry tie breaking and conservative split-plane pruning.
struct PaletteTree {
    nodes: Vec<PaletteNode>,
    root: i16,
    unique: bool,
    seeds: Option<[u8; 512]>,
}

impl PaletteTree {
    fn new(channels: &[[i32; 4]], seed: bool) -> Self {
        let mut nodes = channels
            .iter()
            .enumerate()
            .map(|(index, &channels)| PaletteNode {
                channels,
                index: index as u8,
                axis: 0,
                left: -1,
                right: -1,
            })
            .collect::<Vec<_>>();
        let unique = channels
            .iter()
            .enumerate()
            .all(|(i, color)| !channels[..i].contains(color));
        let root = Self::build(&mut nodes, 0);
        let mut tree = Self {
            nodes,
            root,
            unique,
            seeds: None,
        };
        if seed {
            let mut node_for_index = [0; 256];
            for (i, node) in tree.nodes.iter().enumerate() {
                node_for_index[usize::from(node.index)] = i as u8;
            }
            let mut seeds = [0; 512];
            for (i, entry) in seeds.iter_mut().enumerate() {
                let target = [
                    ((i >> 6) << 13 | 1 << 12) as i32,
                    (((i >> 3) & 7) << 13 | 1 << 12) as i32,
                    ((i & 7) << 13 | 1 << 12) as i32,
                    0xffff,
                ];
                *entry = node_for_index[usize::from(tree.nearest(target))];
            }
            tree.seeds = Some(seeds);
        }
        tree
    }

    fn build(nodes: &mut [PaletteNode], offset: usize) -> i16 {
        if nodes.is_empty() {
            return -1;
        }
        let mut minimum = nodes[0].channels;
        let mut maximum = minimum;
        for node in &nodes[1..] {
            for axis in 0..3 {
                minimum[axis] = minimum[axis].min(node.channels[axis]);
                maximum[axis] = maximum[axis].max(node.channels[axis]);
            }
        }
        let mut axis = 0;
        for next in 1..3 {
            if maximum[next] - minimum[next] > maximum[axis] - minimum[axis] {
                axis = next;
            }
        }
        nodes.sort_unstable_by_key(|node| (node.channels[axis], node.index));
        let middle = nodes.len() / 2;
        let left = Self::build(&mut nodes[..middle], offset);
        let right = Self::build(&mut nodes[middle + 1..], offset + middle + 1);
        nodes[middle].axis = axis;
        nodes[middle].left = left;
        nodes[middle].right = right;
        (offset + middle) as i16
    }

    fn nearest(&self, target: [i32; 4]) -> u8 {
        let difference = |a: i32, b: i32| {
            let delta = (a - b) as u32;
            delta.wrapping_mul(delta) >> 2
        };
        let distance = |node: &PaletteNode| {
            difference(target[0], node.channels[0])
                + difference(target[1], node.channels[1])
                + difference(target[2], node.channels[2])
        };
        let mut best = (u32::MAX, 0);
        if let Some(seeds) = &self.seeds {
            let index =
                ((target[0] >> 13) << 6 | (target[1] >> 13) << 3 | target[2] >> 13) as usize;
            let node = &self.nodes[usize::from(seeds[index])];
            best = (distance(node), node.index);
        }
        // The 256-entry middle-split tree has depth at most 9, as in Go's
        // paletteTraversalStackCapacity bound.
        let mut stack = [(0_i16, 0_u32); 16];
        stack[0] = (self.root, 0);
        let mut length = 1;
        while length > 0 {
            length -= 1;
            let (index, minimum_distance) = stack[length];
            if minimum_distance > best.0 {
                continue;
            }
            let node = &self.nodes[index as usize];
            let distance = distance(node);
            if distance == 0 && self.unique {
                return node.index;
            }
            best = best.min((distance, node.index));
            let (near, far) = if target[node.axis] >= node.channels[node.axis] {
                (node.right, node.left)
            } else {
                (node.left, node.right)
            };
            if far >= 0 {
                stack[length] = (far, difference(target[node.axis], node.channels[node.axis]));
                length += 1;
            }
            if near >= 0 {
                stack[length] = (near, 0);
                length += 1;
            }
        }
        best.1
    }
}

/// Input is the premultiplied RGBA raster produced by tiny-skia. Quantize
/// each source frame before centering, as xgif.QuantizeImage does.
pub(crate) fn frame(
    pixels: &[u8],
    source_width: u16,
    source_height: u16,
    width: u16,
    height: u16,
    delay: u16,
) -> gif::Frame<'static> {
    frame_at(
        pixels,
        source_width,
        [width, height],
        [(width - source_width) / 2, (height - source_height) / 2],
        delay,
    )
}

pub(crate) fn frame_at(
    pixels: &[u8],
    source_width: u16,
    [width, height]: [u16; 2],
    [offset_x, offset_y]: [u16; 2],
    delay: u16,
) -> gif::Frame<'static> {
    quantize(pixels, source_width).normalize([width, height], [offset_x, offset_y], delay)
}

pub(crate) struct QuantizedFrame {
    pub(crate) width: u16,
    pub(crate) indices: Vec<u8>,
    pub(crate) palette: Vec<[u8; 4]>,
}

pub(crate) fn quantize(pixels: &[u8], source_width: u16) -> QuantizedFrame {
    let palette = palette(pixels);
    // Diagnostic dump of the first quantized frame; compiled out of
    // ordinary builds.
    #[cfg(feature = "diagnostic-traces")]
    if let Ok(dir) = std::env::var("K16_DUMP_QUANT") {
        static DUMPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !DUMPED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            std::fs::write(format!("{dir}/frame.rgba"), pixels).unwrap();
            let height = pixels.len() / (usize::from(source_width) * 4);
            let colors = palette
                .iter()
                .map(|color| format!("{:02x}{:02x}{:02x}", color[0], color[1], color[2]))
                .collect::<Vec<_>>()
                .join(" ");
            std::fs::write(
                format!("{dir}/meta.txt"),
                format!("{source_width} {height}\n{colors}\n"),
            )
            .unwrap();
        }
    }
    let channels = palette
        .iter()
        .map(|color| color.map(|value| i32::from(value) * 0x101))
        .collect::<Vec<_>>();
    let dimensions = if pixels.chunks_exact(4).all(|pixel| pixel[3] == 255) {
        3
    } else {
        4
    };
    let tree = (dimensions == 3 && channels.len() > 16)
        .then(|| PaletteTree::new(&channels, pixels.len() / 4 >= 1024));
    // One index per pixel of every whole row.
    let rows = pixels.len() / (usize::from(source_width) * 4);
    let mut indices = vec![0_u8; rows * usize::from(source_width)];
    let mut current = vec![[0_i32; 4]; usize::from(source_width) + 2];
    let mut next = current.clone();
    // A direct-mapped memo of nearest palette entries. The search is a pure
    // function of the dithered color, so the memo only saves work. Dithered
    // channels lie in 0..=0xffff and pack into one word; an empty slot's
    // index is out of palette range.
    const MEMO_BITS: u32 = 12;
    const EMPTY: u16 = u16::MAX;
    let mut nearest_memo = vec![(0_u64, EMPTY); 1 << MEMO_BITS];
    // A pixel whose carried error rounds away (|error| < 16 on every axis)
    // targets its own color exactly. If that color's nearest entry matched
    // it with zero error on every searched axis, the pixel takes that index
    // and diffuses nothing. A direct-mapped memo of such exact colors lets
    // flat and few-color regions skip the search and the diffusion.
    const EXACT_BITS: u32 = 9;
    let mut exact_memo = vec![(0_u32, EMPTY); 1 << EXACT_BITS];
    let exact_slot =
        |color: u32| (color.wrapping_mul(0x9e37_79b1) >> (32 - EXACT_BITS)) as usize;
    // The most recent exact color, checked before the memo.
    let mut last_exact = (0_u32, EMPTY);
    let width = usize::from(source_width);
    for (row, row_indices) in pixels
        .chunks_exact(width * 4)
        .zip(indices.chunks_exact_mut(width))
    {
        for (x, (pixel, slot_index)) in row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(row_indices.iter_mut())
            .enumerate()
        {
            let color = u32::from_le_bytes(*pixel);
            // |carried| < 16 on every axis, i.e. carried + 15 in 0..=30. The
            // OR test is conservative: it never passes a carry out of range.
            let carried = current[x + 1];
            if ((carried[0] + 15) | (carried[1] + 15) | (carried[2] + 15) | (carried[3] + 15))
                as u32
                <= 30
            {
                if last_exact.1 != EMPTY && last_exact.0 == color {
                    *slot_index = last_exact.1 as u8;
                    continue;
                }
                let remembered = exact_memo[exact_slot(color)];
                if remembered.1 != EMPTY && remembered.0 == color {
                    last_exact = remembered;
                    *slot_index = remembered.1 as u8;
                    continue;
                }
            }
            let target = std::array::from_fn::<_, 4, _>(|axis| {
                (i32::from(pixel[axis]) * 0x101 + carried[axis] / 16).clamp(0, 0xffff)
            });
            let key = (target[0] as u64) << 48
                | (target[1] as u64) << 32
                | (target[2] as u64) << 16
                | target[3] as u64;
            let slot = (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - MEMO_BITS)) as usize;
            let index = if nearest_memo[slot].1 != EMPTY && nearest_memo[slot].0 == key {
                nearest_memo[slot].1 as u8
            } else {
                let index = tree.as_ref().map_or_else(
                    || nearest(&channels, dimensions, target),
                    |tree| tree.nearest(target),
                );
                nearest_memo[slot] = (key, u16::from(index));
                index
            };
            *slot_index = index;
            let mut diffused = false;
            for axis in 0..dimensions {
                let error = target[axis] - channels[usize::from(index)][axis];
                diffused |= error != 0;
                next[x][axis] += error * 3;
                next[x + 1][axis] += error * 5;
                next[x + 2][axis] += error;
                current[x + 2][axis] += error * 7;
            }
            if !diffused && (0..4).all(|axis| target[axis] == i32::from(pixel[axis]) * 0x101) {
                last_exact = (color, u16::from(index));
                exact_memo[exact_slot(color)] = last_exact;
            }
        }
        std::mem::swap(&mut current, &mut next);
        next.fill([0; 4]);
    }
    QuantizedFrame {
        width: source_width,
        indices,
        palette,
    }
}

impl QuantizedFrame {
    pub(crate) fn normalize(
        self,
        [width, height]: [u16; 2],
        [offset_x, offset_y]: [u16; 2],
        delay: u16,
    ) -> gif::Frame<'static> {
        let Self {
            width: source_width,
            indices,
            mut palette,
        } = self;
        // finishQuantizedRaster pads the palette before paletteWithBackground.
        let transparent = palette.iter().position(|color| color[3] == 0);
        palette.resize(palette.len().max(2).next_power_of_two(), [0, 0, 0, 255]);
        let background = if palette.len() == 256 {
            let mut brightest = (0, 0);
            for (index, color) in palette.iter().enumerate() {
                let sum = color[..3].iter().map(|&value| u32::from(value)).sum();
                if sum > brightest.0 {
                    brightest = (sum, index);
                }
            }
            palette[brightest.1] = [255; 4];
            brightest.1
        } else {
            let index = palette.len();
            palette.push([255; 4]);
            index
        };
        let size = usize::from(width) * usize::from(height);
        let canvas = if width == source_width && indices.len() == size {
            indices
        } else {
            let mut canvas = vec![background as u8; size];
            let (offset_x, offset_y) = (usize::from(offset_x), usize::from(offset_y));
            for (y, row) in indices.chunks_exact(usize::from(source_width)).enumerate() {
                let start = (y + offset_y) * usize::from(width) + offset_x;
                canvas[start..start + row.len()].copy_from_slice(row);
            }
            canvas
        };
        gif::Frame {
            width,
            height,
            delay,
            transparent: transparent.map(|index| index as u8),
            palette: Some(
                palette
                    .into_iter()
                    .flat_map(|color| [color[0], color[1], color[2]])
                    .collect(),
            ),
            buffer: Cow::Owned(canvas),
            ..gif::Frame::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn palette_tree_keeps_first_entry_for_equal_distances_and_duplicate_colors() {
        // lib/xgif/xgif.go paletteTree.nearest preserves image/color
        // Palette.Index's first entry on ties, even across split planes.
        let mut channels = (0..33)
            .map(|i| [i * 2000, 0x4000, 0x8000, 0xffff])
            .collect::<Vec<_>>();
        channels[27] = channels[3];
        channels[31] = channels[30];
        for seed in [false, true] {
            let tree = PaletteTree::new(&channels, seed);
            assert_eq!(tree.nearest(channels[3]), 3);
            assert_eq!(tree.nearest(channels[30]), 30);
            assert_eq!(tree.nearest([7000, 0x4000, 0x8000, 0xffff]), 3);
            for r in (0..=0xffff).step_by(257) {
                let target = [r, 0, 0xffff, 0xffff];
                assert_eq!(tree.nearest(target), nearest(&channels, 3, target));
            }
        }
    }

    #[test]
    fn median_cut_dither_and_centering_match_pinned_xgif() {
        // More than 256 colors exercises median cut and nonzero error diffusion.
        // Expected decoded RGB comes from pinned xgif.QuantizeImage followed by
        // NormalizePalettedImage; the reproducer is in the run-26 evidence.
        let mut rgba = Vec::new();
        for y in 0..16 {
            for x in 0..32 {
                rgba.extend_from_slice(&[
                    (x * 7 + y * 11) as u8,
                    (x * 13 + y * 3) as u8,
                    (x * 5 + y * 17) as u8,
                    255,
                ]);
            }
        }
        let frame = frame(&rgba, 32, 16, 36, 20, 1);
        let palette = frame.palette.as_ref().unwrap();
        let rgb = frame
            .buffer
            .iter()
            .flat_map(|&index| {
                let offset = usize::from(index) * 3;
                palette[offset..offset + 3].iter().copied()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            format!("{:x}", Sha256::digest(rgb)),
            "3aaa8187470708bc047bc1a1026cb01d69c7ddab5c5dfe2d55931d2952860cf3"
        );
    }
}
