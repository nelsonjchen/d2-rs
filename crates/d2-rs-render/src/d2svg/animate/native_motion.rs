// SPDX-License-Identifier: MPL-2.0
// Port of the shape tracks in d2animate/native_motion.go and partial_motion.go.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::ops::Range;

use quick_xml::events::Event;

use super::frame_xml::{self, Element, Namespace, offset};
use super::motion_shape::{self, Tick};
use super::static_shapes::shape_class;
use super::{FrameClock, compact, percentage};
use crate::target::{TargetShape, playback::PlaybackFrame};

#[derive(Default)]
pub(super) struct Motion {
    pub art: String,
    pub css: String,
    pub needs_frame_clock: bool,
    animated: HashSet<String>,
}

struct Child {
    range: Range<usize>,
    class: String,
    resources: Vec<String>,
    resource_only: bool,
}

struct ParsedFrame<'a> {
    children: Vec<Child>,
    // None marks a class that occurs more than once.
    positions: HashMap<String, Option<usize>>,
    shapes: HashMap<String, &'a TargetShape>,
}

fn parse<'a>(frame: PlaybackFrame<'a>, source: &str, hash: &str) -> Option<ParsedFrame<'a>> {
    let mut reader = frame_xml::reader(source);
    frame_xml::root_offset(&mut reader, hash)?;
    let mut children = Vec::new();
    let mut positions = HashMap::new();
    let mut depth = 0;
    loop {
        let start = offset(&reader);
        match reader.read_event().ok()? {
            Event::Start(event) => {
                let element = Element::read(&reader, &event)?;
                if depth >= 128
                    || matches!(element.name, "svg" | "use")
                    || !compact::safe_paint_element(&element, &source[start..offset(&reader)])
                {
                    return None;
                }
                if depth == 0 {
                    let class = if element.name == "g" && element.space == Namespace::None {
                        element.attr("class")
                    } else {
                        ""
                    };
                    if !class.is_empty() {
                        positions
                            .entry(class.to_owned())
                            .and_modify(|at| *at = None)
                            .or_insert(Some(children.len()));
                    }
                    children.push(Child {
                        range: start..0,
                        class: class.to_owned(),
                        resources: Vec::new(),
                        resource_only: matches!(element.name, "mask" | "defs" | "marker"),
                    });
                }
                let id = element.attr("id");
                if !id.is_empty() {
                    children.last_mut()?.resources.push(id.to_owned());
                }
                depth += 1;
            }
            Event::End(_) if depth == 0 => {
                if !source[offset(&reader)..].trim().is_empty() {
                    return None;
                }
                break;
            }
            Event::End(_) => {
                depth -= 1;
                if depth == 0 {
                    children.last_mut()?.range.end = offset(&reader);
                }
            }
            Event::Text(event) if depth > 0 => {
                frame_xml::text(&event)?;
            }
            Event::CData(_) if depth > 0 => {}
            _ => return None,
        }
    }
    let mut shapes = HashMap::new();
    for shape in frame.diagram.shapes_slice() {
        if !shape.classes.is_empty() {
            return None;
        }
        if shape.link.is_empty()
            && shape.tooltip.is_empty()
            && !shape.animated
            && shape.icon.is_none()
        {
            shapes.insert(shape_class(&shape.id), shape);
        }
    }
    Some(ParsedFrame {
        children,
        positions,
        shapes,
    })
}

#[derive(Clone, Copy)]
struct Film<'a, 'b> {
    frames: &'a [PlaybackFrame<'b>],
    svgs: &'a [&'a str],
    parsed: &'a [OnceCell<Option<ParsedFrame<'b>>>],
    hash: &'a str,
    total: i64,
    first: usize,
    start: i64,
}

impl<'a, 'b> Film<'a, 'b> {
    fn row(self, index: usize) -> Option<&'a ParsedFrame<'b>> {
        self.parsed[index]
            .get_or_init(|| parse(self.frames[index], self.svgs[index], self.hash))
            .as_ref()
    }

    fn clock(self) -> Vec<Tick> {
        let mut ms = self.start;
        let mut clock = Vec::with_capacity(self.frames.len() + 1);
        for frame in self.frames {
            clock.push(Tick {
                at_ms: ms as f64 + frame.uniform_start_ms.unwrap_or_default(),
                percentage: percentage(ms, self.total, frame.uniform_start_ms),
                tween: frame.tween_sample,
                incoming_ms: if frame.tween_sample {
                    0
                } else {
                    frame.diagram.tween_duration_ms
                },
            });
            ms += frame.duration_ms;
        }
        clock.push(Tick {
            at_ms: self.total as f64,
            percentage: "100%".into(),
            tween: false,
            incoming_ms: 0,
        });
        clock
    }

    // Check the ends before decoding every SVG in a long span.
    fn may_have_motion(self) -> Option<bool> {
        let last = self.frames.len() - 1;
        let (first, end) = (self.row(0)?, self.row(last)?);
        let mut scans = 0;
        for child in &first.children {
            let id = &child.class;
            let Some(k) = end.positions.get(id).copied().flatten() else {
                continue;
            };
            let (Some(start_shape), Some(end_shape)) = (first.shapes.get(id), end.shapes.get(id))
            else {
                continue;
            };
            if first.positions.get(id).copied().flatten().is_none() {
                continue;
            }
            let raw = &self.svgs[0][child.range.clone()];
            let Some((_, signature)) = motion_shape::read(raw, start_shape) else {
                continue;
            };
            let final_markup = &self.svgs[last][end.children[k].range.clone()];
            if final_markup != raw {
                if motion_shape::read(final_markup, end_shape).is_some_and(|(_, s)| s == signature)
                {
                    return Some(true);
                }
                continue;
            }
            // An object can return to its start. Bound the number of
            // full-frame searches before falling back to the XML index.
            if scans == 4
                || self.svgs[1..last].iter().any(|frame| {
                    !frame.contains(raw)
                        || frame.matches(id).take(2).count() != 1
                        || frame.contains("&#")
                })
            {
                return Some(true);
            }
            scans += 1;
        }
        Some(false)
    }
}

#[derive(Default)]
struct Artwork<'a> {
    body: String,
    resources: HashMap<&'a str, usize>,
    gaps: Vec<Range<usize>>,
    gap_index: usize,
    needs_frame_clock: bool,
}

impl<'a> Artwork<'a> {
    fn write_gap(&mut self, raw: &str) {
        if !raw.is_empty() {
            let start = self.body.len();
            self.body.push_str(raw);
            self.gaps.push(start..self.body.len());
        }
    }

    // Stable anchors preserve paint order and partition the residual content.
    // An ID may appear in more than one frame, but its first definition must
    // stay in the same paint slot.
    fn gap(
        &mut self,
        film: Film<'_, '_>,
        rows: &[&'a ParsedFrame<'_>],
        cursors: &[usize],
        ends: &[usize],
    ) -> Option<()> {
        self.gap_index += 1;
        let mut chunks = Vec::with_capacity(rows.len());
        let mut defs_only = true;
        for (i, row) in rows.iter().enumerate() {
            let children = &row.children[cursors[i]..ends[i]];
            for child in children {
                defs_only &= child.resource_only;
                for id in &child.resources {
                    if self
                        .resources
                        .insert(id, self.gap_index)
                        .is_some_and(|gap| gap != self.gap_index)
                    {
                        return None;
                    }
                }
            }
            let chunk = children
                .first()
                .zip(children.last())
                .map_or("", |(first, last)| {
                    &film.svgs[i][first.range.start..last.range.end]
                });
            chunks.push(chunk);
        }
        if chunks.iter().all(|chunk| *chunk == chunks[0]) {
            self.write_gap(chunks[0]);
        } else if defs_only {
            for chunk in chunks {
                self.write_gap(chunk);
            }
        } else {
            self.needs_frame_clock = true;
            for (i, chunk) in chunks
                .into_iter()
                .enumerate()
                .filter(|(_, s)| !s.is_empty())
            {
                write!(
                    self.body,
                    r#"<g style="animation: d2Transition-{}-{} {}ms steps(1,end) infinite">"#,
                    film.hash,
                    film.first + i,
                    film.total
                )
                .unwrap();
                self.write_gap(chunk);
                self.body.push_str("</g>");
            }
        }
        Some(())
    }

    fn finish(self, hash: &str, whole_film: bool) -> String {
        if !self.needs_frame_clock || !whole_film || self.gaps.len() < 2 {
            return self.body;
        }
        let open = format!(r#"<g class="{hash}">"#);
        let wrapped = self
            .gaps
            .iter()
            .map(|span| format!("{open}{}</g>", &self.body[span.clone()]))
            .collect::<Vec<_>>();
        let frames = wrapped.iter().map(String::as_str).collect::<Vec<_>>();
        let Some((mut output, reduced)) = compact::share(&frames, hash) else {
            return self.body;
        };
        let mut at = 0;
        for (span, frame) in self.gaps.into_iter().zip(reduced) {
            output.push_str(&self.body[at..span.start]);
            output.push_str(&frame[open.len()..frame.len() - "</g>".len()]);
            at = span.end;
        }
        output.push_str(&self.body[at..]);
        output
    }
}

fn span(
    film: Film<'_, '_>,
    mut accepted: Option<&mut HashSet<String>>,
    suffix: &str,
) -> Result<Option<Motion>, ()> {
    if film.frames.len() < 2
        || !film.frames.iter().any(|f| f.tween_sample)
        || (accepted.is_none() && film.frames.len() > 4 && !film.may_have_motion().unwrap_or(false))
    {
        return Ok(None);
    }
    let Some(rows) = (0..film.frames.len())
        .map(|i| film.row(i))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
    let clock = film.clock();
    let mut motion = Motion::default();
    let mut art = Artwork::default();
    write!(art.body, r#"<g class="{}">"#, film.hash).unwrap();
    let mut cursors = vec![0; rows.len()];
    let mut indices = Vec::with_capacity(rows.len());
    let mut poses = Vec::with_capacity(rows.len());
    for (index, child) in rows[0].children.iter().enumerate() {
        let id = &child.class;
        let Some(shape) = rows[0].shapes.get(id) else {
            continue;
        };
        let raw = &film.svgs[0][child.range.clone()];
        let Some((first_pose, signature)) = motion_shape::read(raw, shape) else {
            continue;
        };
        indices.clear();
        poses.clear();
        for (i, row) in rows.iter().enumerate() {
            let Some(k) = row.positions.get(id).copied().flatten() else {
                break;
            };
            let Some(shape) = row.shapes.get(id).filter(|_| k >= cursors[i]) else {
                break;
            };
            let markup = &film.svgs[i][row.children[k].range.clone()];
            let pose = if markup == raw {
                None
            } else {
                let Some((pose, sig)) = motion_shape::read(markup, shape) else {
                    break;
                };
                if sig != signature || !first_pose.paint_matches(&pose) {
                    break;
                }
                Some(pose)
            };
            indices.push(k);
            poses.push((pose, shape.motion_offset.is_some()));
        }
        if indices.len() != rows.len() {
            continue;
        }
        art.gap(film, &rows, &cursors, &indices).ok_or(())?;
        let prefix = format!("d2Motion-{}{suffix}-{index}", film.hash);
        if let Some(accepted) = accepted.as_deref_mut() {
            accepted.insert(id.clone());
        }
        if motion_shape::write_tracks(
            &mut motion.css,
            &prefix,
            &clock,
            &first_pose,
            &poses,
            film.total,
        ) {
            motion.animated.insert(id.clone());
            write!(art.body, r#"<g class="{prefix}">{raw}</g>"#).unwrap();
        } else {
            art.body.push_str(raw);
        }
        for (cursor, &index) in cursors.iter_mut().zip(&indices) {
            *cursor = index + 1;
        }
    }
    if motion.animated.is_empty() {
        return Ok(None);
    }
    indices.clear();
    indices.extend(rows.iter().map(|row| row.children.len()));
    art.gap(film, &rows, &cursors, &indices).ok_or(())?;
    art.body.push_str("</g>");
    motion.needs_frame_clock = art.needs_frame_clock;
    motion.art = art.finish(film.hash, suffix.is_empty());
    Ok(Some(motion))
}

fn write_window(
    motion: &mut Motion,
    film: Film<'_, '_>,
    name: &str,
    first: usize,
    end: usize,
    start: i64,
    duration: i64,
) {
    FrameClock {
        hash: film.hash,
        total_ms: film.total,
        hidden: "{opacity:0}",
        visible: "{opacity:1}",
    }
    .write(
        &mut motion.css,
        name,
        first,
        [start, start + duration],
        [
            film.frames[first].uniform_start_ms,
            film.frames.get(end).and_then(|f| f.uniform_start_ms),
        ],
    );
}

fn local_motion(film: Film<'_, '_>, global: Option<&Motion>) -> Option<Motion> {
    let mut steps = Vec::new();
    let mut gained = false;
    let mut start = 0;
    let mut first = 0;
    while first < film.frames.len() {
        let end = first
            + film.frames[first..]
                .iter()
                .position(|frame| !frame.tween_sample)?
            + 1;
        let duration = film.frames[first..end]
            .iter()
            .map(|f| f.duration_ms)
            .sum::<i64>();
        if film.frames[first].tween_sample && (first > 0 || end < film.frames.len()) {
            let mut accepted = HashSet::new();
            let local = span(
                Film {
                    frames: &film.frames[first..end],
                    svgs: &film.svgs[first..end],
                    parsed: &film.parsed[first..end],
                    first,
                    start,
                    ..film
                },
                global.map(|_| &mut accepted),
                &format!("-step{first}"),
            );
            if global.is_some_and(|motion| local.is_err() || !motion.animated.is_subset(&accepted))
            {
                return None;
            }
            if let Ok(Some(local)) = local {
                gained |= global.is_none_or(|motion| !local.animated.is_subset(&motion.animated));
                steps.push((first, end, start, duration, local));
            }
        }
        first = end;
        start += duration;
    }
    if !gained {
        return None;
    }

    let mut motion = Motion::default();
    let (mut at, mut start) = (0, 0);
    // The sentinel writes the remaining uncompressed boards after the last step.
    for (first, end, step_start, duration, local) in steps
        .into_iter()
        .map(|(first, end, start, duration, local)| (first, end, start, duration, Some(local)))
        .chain(std::iter::once((
            film.frames.len(),
            film.frames.len(),
            0,
            0,
            None,
        )))
    {
        while at < first {
            // Links and autonomous clocks need their original document.
            film.row(at)?;
            let duration = film.frames[at].duration_ms;
            let name = if film.frames[at].tween_sample {
                motion.needs_frame_clock = true;
                "d2Transition"
            } else {
                write_window(
                    &mut motion,
                    film,
                    "d2MotionBoard",
                    at,
                    at + 1,
                    start,
                    duration,
                );
                "d2MotionBoard"
            };
            write!(
                motion.art,
                r#"<g style="animation: {name}-{}-{at} {}ms steps(1,end) infinite">{}</g>"#,
                film.hash, film.total, film.svgs[at]
            )
            .unwrap();
            at += 1;
            start += duration;
        }
        if let Some(local) = local {
            motion.css.push_str(&local.css);
            write_window(
                &mut motion,
                film,
                "d2MotionStep",
                first,
                end,
                step_start,
                duration,
            );
            write!(
                motion.art,
                r#"<g style="animation:d2MotionStep-{}-{first} {}ms steps(1,end) infinite">{}</g>"#,
                film.hash, film.total, local.art
            )
            .unwrap();
            motion.needs_frame_clock |= local.needs_frame_clock;
            at = end;
            start += duration;
        }
    }
    Some(motion)
}

pub(super) fn compose(
    frames: &[PlaybackFrame<'_>],
    svgs: &[&str],
    hash: &str,
    total: i64,
) -> Option<Motion> {
    if frames.len() < 2 || frames.len() != svgs.len() || !frames.iter().any(|f| f.tween_sample) {
        return None;
    }
    let parsed = (0..frames.len())
        .map(|_| OnceCell::new())
        .collect::<Vec<_>>();
    let film = Film {
        frames,
        svgs,
        parsed: &parsed,
        hash,
        total,
        first: 0,
        start: 0,
    };
    let global = span(film, None, "").ok().flatten();
    if global
        .as_ref()
        .is_some_and(|motion| !motion.needs_frame_clock)
    {
        return global;
    }
    local_motion(film, global.as_ref()).or(global)
}
