// SPDX-License-Identifier: MPL-2.0
// Port of D2 d2renderers/d2animate/layer_links.go.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;

use quick_xml::events::Event;

use super::super::{render::base64_class, svgtext::escape_text};
use super::PlaybackFrame;
use super::frame_xml::{self, Element, Namespace};
use super::layer_camera::{self, FrameLeg, Rect, RouteTiming, Viewport, Window, Zoom};
use super::layer_navigation::{LayerSlot, Navigation};
use super::layer_pullback::Pullback;
use crate::target::TargetShape;

pub(super) struct Link {
    pub id: String,
    from: usize,
    pub to: usize,
    inner: Option<usize>,
    pub legs: Vec<FrameLeg>,
    cameras: Vec<String>,
    pub duration_ms: i64,
}

#[derive(Default)]
pub(super) struct BoundLinks<'a> {
    pub artwork: Vec<Cow<'a, [u8]>>,
    pub links: Vec<Link>,
}

struct Candidate {
    class: String,
    opening: String,
    connection: bool,
    link: Link,
}

fn is_board_link(href: &str) -> bool {
    href == "root" || href.starts_with("root.")
}

fn anchor(href: &str) -> String {
    let href = escape_text(href);
    format!(r#"<a href="{href}" xlink:href="{href}">"#)
}

pub(super) fn has_links(frames: &[PlaybackFrame<'_>]) -> bool {
    frames.iter().any(|frame| {
        frame
            .diagram
            .shapes
            .iter()
            .flatten()
            .any(|s| is_board_link(&s.link))
            || frame
                .diagram
                .connections
                .iter()
                .flatten()
                .any(|c| is_board_link(&c.link))
    })
}

pub(super) fn bind<'a, 'b>(
    nav: &mut Navigation<'b>,
    frames: &[PlaybackFrame<'b>],
    artwork: &'a [Vec<u8>],
    hash: &str,
    movement_ms: i64,
) -> BoundLinks<'a> {
    let mut bound = Vec::new();
    let mut updated = Vec::new();
    let mut next_route = 0;
    for (i, frame) in frames.iter().enumerate() {
        let candidates = candidates(nav, frame, hash, movement_ms, i, &mut next_route);
        if candidates.is_empty() {
            continue;
        }
        let Ok(svg) = std::str::from_utf8(&artwork[i]) else {
            continue;
        };
        let Some(spans) = find(svg, &candidates).filter(|spans| !spans.is_empty()) else {
            continue;
        };
        let mut output = String::with_capacity(svg.len());
        let mut matched = vec![false; candidates.len()];
        let mut start = 0;
        for (span, route) in spans {
            output.push_str(&svg[start..span.start]);
            let id = &candidates[route].link.id;
            write!(output, r##"<a href="#{id}" xlink:href="#{id}">"##).unwrap();
            start = span.end;
            matched[route] = true;
        }
        output.push_str(&svg[start..]);
        if updated.is_empty() {
            updated.extend(artwork.iter().map(|frame| Cow::Borrowed(frame.as_slice())));
        }
        updated[i] = Cow::Owned(output.into_bytes());
        bound.extend(
            candidates
                .into_iter()
                .zip(matched)
                .filter_map(|(candidate, matched)| matched.then_some(candidate.link)),
        );
    }
    BoundLinks {
        artwork: updated,
        links: bound,
    }
}

pub(super) fn planned_links<'a>(
    nav: &mut Navigation<'a>,
    frames: &[PlaybackFrame<'a>],
    movement_ms: i64,
) -> Vec<Link> {
    let mut next_route = 0;
    frames
        .iter()
        .enumerate()
        .flat_map(|(i, frame)| {
            candidates(nav, frame, "", movement_ms, i, &mut next_route)
                .into_iter()
                .map(|candidate| candidate.link)
        })
        .collect()
}

fn candidates<'a>(
    nav: &mut Navigation<'a>,
    frame: &PlaybackFrame<'a>,
    hash: &str,
    movement_ms: i64,
    i: usize,
    next_route: &mut usize,
) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    let mut add = |id: &str, href, shape: Option<&TargetShape>| {
        let Some(board) = nav.destination(href) else {
            return;
        };
        let Some(to) = nav.frame(board) else { return };
        let mut legs = nav.route_to(i, to);
        if let ([leg], Some(shape)) = (legs.as_mut_slice(), shape)
            && leg.zoom.inward
        {
            if shape.width > 0 && shape.height > 0 {
                leg.zoom = Zoom::new(shape, true);
            } else {
                legs.clear();
            }
        }
        let inner = legs
            .last()
            .and_then(|leg| nav.frame_layer(if leg.zoom.inward { to } else { i }));
        if movement_ms == 0 {
            legs.clear();
        }
        let duration_ms = RouteTiming::new(&legs, movement_ms).duration_ms();
        candidates.push(Candidate {
            class: base64_class(id),
            opening: anchor(href),
            connection: shape.is_none(),
            link: Link {
                id: format!("d2-layer-link-{hash}-{}", *next_route),
                from: i,
                to,
                inner,
                legs,
                cameras: Vec::new(),
                duration_ms,
            },
        });
        *next_route += 1;
    };
    for shape in frame.diagram.shapes.iter().flatten() {
        add(&shape.id, &shape.link, Some(shape));
    }
    for edge in frame.diagram.connections.iter().flatten() {
        add(&edge.id, &edge.link, None);
    }
    candidates
}

// Inspect the renderer's wrapper groups without rewriting anchors inside rich
// text, embedded images or masked artwork with the same href.
fn find(svg: &str, candidates: &[Candidate]) -> Option<Vec<(Range<usize>, usize)>> {
    let mut shapes = HashMap::new();
    let mut edges = HashMap::new();
    for (i, candidate) in candidates.iter().enumerate() {
        if candidate.connection {
            edges.insert(candidate.class.as_str(), i);
        } else {
            shapes.insert((candidate.opening.as_str(), candidate.class.as_str()), i);
        }
    }
    let mut matches = Vec::new();
    let mut reader = frame_xml::reader(svg);
    let mut depth = 0;
    let mut anchor = None::<(Range<usize>, usize)>;
    let mut edge = None::<(usize, usize)>;
    loop {
        let start = frame_xml::offset(&reader);
        match reader.read_event().ok()? {
            Event::Start(event) => {
                let end = frame_xml::offset(&reader);
                let element = Element::read(&reader, &event)?;
                let is_svg = matches!(element.space, Namespace::None | Namespace::Svg);
                let class = || element.attr("class").split(' ').next().unwrap_or_default();
                if is_svg && element.name == "a" && anchor.is_none() {
                    let span = start..end;
                    if let Some((route, _)) = edge
                        && svg[span.clone()] == candidates[route].opening
                    {
                        matches.push((span, route));
                        skip_element(&mut reader)?;
                        continue;
                    }
                    anchor = Some((span, depth + 1));
                } else if is_svg
                    && element.name == "g"
                    && anchor.as_ref().is_some_and(|(_, level)| *level == depth)
                {
                    if let Some((span, _)) = &mut anchor
                        && span.start < span.end
                    {
                        if let Some(&route) = shapes.get(&(&svg[span.clone()], class())) {
                            matches.push((span.clone(), route));
                        }
                        *span = 0..0;
                    }
                    skip_element(&mut reader)?;
                    continue;
                } else if is_svg && (element.name == "g" || (depth == 0 && element.name == "svg")) {
                    if let Some(&route) = edges.get(class()) {
                        edge = Some((route, depth + 1));
                    }
                } else {
                    skip_element(&mut reader)?;
                    continue;
                }
                depth += 1;
            }
            Event::End(_) => {
                if edge.is_some_and(|(_, level)| level == depth) {
                    edge = None;
                }
                if anchor.as_ref().is_some_and(|(_, level)| *level == depth) {
                    anchor = None;
                }
                depth -= 1;
            }
            Event::Eof => return (depth == 0).then_some(matches),
            _ => {}
        }
    }
}

fn skip_element(reader: &mut frame_xml::Reader<'_>) -> Option<()> {
    let mut remaining = 1;
    while remaining > 0 {
        match reader.read_event().ok()? {
            Event::Start(_) => remaining += 1,
            Event::End(_) => remaining -= 1,
            Event::Eof => return None,
            _ => {}
        }
    }
    Some(())
}

impl Link {
    pub fn has_camera(&self) -> bool {
        self.duration_ms > 0
    }

    pub fn sequence(&self, slots: &[LayerSlot]) -> Option<LayerSlot> {
        let slot = *slots.get(self.to)?;
        ((self.has_camera() || self.inner.is_some()) && slot.count > 1).then_some(slot)
    }
}

pub(super) fn slots(
    nav: &Navigation<'_>,
    frames: &[PlaybackFrame<'_>],
    links: &[Link],
) -> Vec<LayerSlot> {
    let mut slots = nav.slots(frames, links.iter().filter_map(|link| link.inner));
    if !links
        .iter()
        .any(|link| link.has_camera() || link.sequence(&slots).is_some())
    {
        slots.clear();
    }
    slots
}

pub(super) fn write_click_zooms(
    css: &mut String,
    links: &mut [Link],
    hash: &str,
    viewport: &Viewport,
    movement_ms: i64,
) {
    #[derive(Default, Eq, Hash, PartialEq)]
    struct Track {
        arrival: Zoom,
        departure: Zoom,
        neighbors: [Option<Rect>; 2],
        position: usize,
        legs: usize,
        origin: usize,
        pullback: bool,
    }

    let mut keyframes = HashMap::<Track, String>::new();
    for link in links.iter_mut().filter(|link| link.has_camera()) {
        let legs: Vec<_> = link
            .legs
            .iter()
            .map(|leg| leg.placed(&viewport.offsets))
            .collect();
        let timing = RouteTiming::new(&legs, movement_ms);
        let total = link.duration_ms as f64;
        let pullback = Pullback::new(&legs);
        for pos in 0..=legs.len() {
            let arrival = pos.checked_sub(1).map(|i| legs[i].zoom);
            let departure = legs.get(pos).map(|leg| leg.zoom);
            let key = Track {
                arrival: arrival.unwrap_or_default(),
                departure: departure.unwrap_or_default(),
                neighbors: pullback.as_ref().map_or([None, None], |route| {
                    [
                        route.portal(pos.checked_sub(2)),
                        route.portal(Some(pos + 1)),
                    ]
                }),
                position: pos,
                legs: legs.len(),
                origin: if arrival.is_some() && departure.is_some() {
                    link.from
                } else {
                    0
                },
                pullback: pullback.is_some(),
            };
            let count = keyframes.len();
            let name = keyframes.entry(key).or_insert_with(|| {
                let name = format!("d2-click-{hash}-{count}");
                write!(css, "@keyframes {name}{{").unwrap();
                if pos > 1 {
                    css.push_str("0%{opacity:0;visibility:hidden}");
                }
                if let Some(route) = &pullback {
                    route.write(
                        css,
                        viewport.size,
                        pos,
                        Window {
                            start: 0.,
                            duration: total,
                            total,
                        },
                        false,
                    );
                } else {
                    if let Some(zoom) = arrival {
                        let (start, duration) = timing.leg(pos - 1);
                        layer_camera::write_zoom(
                            css,
                            zoom,
                            viewport.size,
                            !zoom.inward,
                            Window {
                                start,
                                duration,
                                total,
                            },
                            false,
                            false,
                        );
                    }
                    if let Some(zoom) = departure {
                        let (start, duration) = timing.leg(pos);
                        layer_camera::write_zoom(
                            css,
                            zoom,
                            viewport.size,
                            zoom.inward,
                            Window {
                                start,
                                duration,
                                total,
                            },
                            false,
                            false,
                        );
                    }
                }
                if pos + 1 < legs.len() {
                    css.push_str("100%{opacity:0;visibility:hidden}");
                }
                css.push('}');
                name
            });
            link.cameras.push(name.clone());
        }
    }
}

pub(super) fn write_targets(out: &mut String, hash: &str, links: &[Link]) {
    for link in links {
        let id = &link.id;
        write!(out, r#"<g id="{id}" class="d2-layer-link-{hash}"/>"#).unwrap();
    }
}

pub(super) fn write_navigation(
    out: &mut String,
    hash: &str,
    links: &[Link],
    slots: &[LayerSlot],
    footer: bool,
    linked_matte: bool,
) {
    let sibling = if footer { "*>" } else { "" };
    let frames = format!(".d2-layer-link-{hash}:target~{sibling}.d2-frame-{hash}");
    write!(out, r#"<style type="text/css"><![CDATA[{frames}{{animation-play-state:paused!important;opacity:0!important;transform:none!important;clip-path:none!important;pointer-events:none!important;--d2-link-visibility:hidden!important}}"#).unwrap();
    let hide = format!("d2-hide-{hash}");
    let inner_hidden = "opacity:0;pointer-events:none;--d2-link-visibility:hidden";
    let inner_visible = "opacity:1;pointer-events:inherit;--d2-link-visibility:initial";
    if links.iter().any(Link::has_camera) {
        write!(out, "@keyframes {hide}{{from,to{{{inner_hidden}}}}}").unwrap();
    }
    let visible = "{opacity:1!important;--d2-link-visibility:initial!important;pointer-events:inherit!important}";
    let prefix = if linked_matte { '.' } else { '#' };
    for link in links {
        let id = &link.id;
        if link.has_camera() {
            let selected = format!("#{id}:target~{sibling}");
            let frame = |index| format!("{selected}{prefix}d2-frame-{hash}-{index}");
            let from = frame(link.from);
            let to = frame(link.to);
            let slot = slots[link.to];
            let group = format!("{selected}.d2-layer-{hash}-{}", slot.id);
            let hold = format!("d2-hold-{id}");
            let duration = format!("var(--d2-click-time,{}ms)", link.duration_ms);
            write!(out, "@keyframes {hold}{{from,to{{opacity:1;pointer-events:none;--d2-link-visibility:initial}}}}{from},{group}{visible}{from}>g{{{inner_hidden};animation:{hold} {duration} step-end}}").unwrap();
            if slot.count > 1 {
                write!(out, "{group}>g{{animation:var(--d2-slot) calc({duration} - {}ms) infinite,var(--d2-intro,{hide}) {duration} step-end;animation-play-state:var(--d2-step-play,running),running}}{to}>g{{--d2-intro:{hold}}}", slot.start_ms).unwrap();
            } else {
                write!(
                    out,
                    "{to}>g{{{inner_visible};animation:{hold} {duration} step-end}}"
                )
                .unwrap();
            }
            for (pos, camera) in link.cameras.iter().enumerate() {
                let index = if pos == 0 {
                    link.from
                } else {
                    link.legs[pos - 1].to
                };
                let selector = frame(index);
                if pos > 0 && pos < link.legs.len() {
                    write!(out, "{selector}{{opacity:1!important;--d2-link-visibility:initial!important}}{selector}>g{{{inner_hidden};animation:{hold} {duration} step-end}}").unwrap();
                }
                let fill = if pos == link.legs.len() { "" } else { " both" };
                write!(
                    out,
                    "{selector}>g>g{{animation:{camera} {duration} linear{fill}}}"
                )
                .unwrap();
            }
            continue;
        }
        if let Some(slot) = link.sequence(slots) {
            let group = format!("#{id}:target~{sibling}.d2-layer-{hash}-{}", slot.id);
            write!(out, "{group}{visible}{group}>g{{animation:var(--d2-slot) {}ms infinite;animation-play-state:var(--d2-step-play,running)}}", -slot.start_ms).unwrap();
        } else {
            write!(
                out,
                "#{id}:target~{sibling}{prefix}d2-frame-{hash}-{}{visible}",
                link.to
            )
            .unwrap();
        }
    }
    write!(out, "@media(prefers-reduced-motion:reduce){{{frames}{{--d2-click-time:0s;--d2-step-play:paused}}}}]]></style>").unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_finds_only_the_connections_own_label_anchor() {
        // v0.10.1 d2animate.TestAnimatedConnectionNavigatesFromItsOwnLabel.
        let open = anchor("root.steps.next");
        let svg = format!(
            r#"<g><g>{open}<text>decoy</text></a></g><svg xmlns="urn:embedded">{open}<text>image</text></a></svg><g class="ZQ=="><path/><g opacity="0.7">{open}<text>next</text></a></g></g></g>"#
        );
        let candidate = Candidate {
            class: base64_class("e"),
            opening: open.clone(),
            connection: true,
            link: Link {
                id: "test".to_owned(),
                from: 0,
                to: 1,
                inner: None,
                legs: Vec::new(),
                cameras: Vec::new(),
                duration_ms: 0,
            },
        };
        let matches = find(&svg, &[candidate]).unwrap();
        assert_eq!(matches.len(), 1);
        let (span, route) = &matches[0];
        assert_eq!(*route, 0);
        assert_eq!(&svg[span.clone()], open);
        assert!(svg[span.end..].starts_with("<text>next</text>"));
    }
}
