// SPDX-License-Identifier: MPL-2.0
// Port of d2renderers/d2animate/static_shapes.go.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;

use base64::Engine as _;
use quick_xml::events::Event;

use super::frame_xml::{self, Element, Namespace, Reader, offset};
use crate::target::TargetDiagram;

pub(super) fn shape_class(id: &str) -> String {
    base64::engine::general_purpose::URL_SAFE.encode(super::super::svgtext::escape_text(id))
}

fn first_grid_frame(root: &TargetDiagram) -> Option<&TargetDiagram> {
    fn visit<'a>(board: &'a TargetDiagram, first: &mut Option<&'a TargetDiagram>, grid: &mut bool) {
        if first.is_none() && !board.is_folder_only {
            *first = Some(board.tween_samples().next().unwrap_or(board));
        }
        *grid |= board.grid_motion;
        for child in board.children() {
            if first.is_some() && *grid {
                break;
            }
            visit(child, first, grid);
        }
    }
    let mut first = None;
    let mut grid = false;
    visit(root, &mut first, &mut grid);
    first.filter(|_| grid)
}

pub(super) fn plain_shape(element: &Element<'_>) -> bool {
    element.space == Namespace::None
        && matches!(
            element.name,
            "g" | "rect" | "ellipse" | "path" | "text" | "tspan"
        )
        && element.attrs.iter().all(|attr| {
            if attr.space != Namespace::None || frame_xml::contains_paint_url(&attr.value) {
                return false;
            }
            match attr.name {
                "x" | "y" | "rx" | "ry" | "cx" | "cy" | "d" | "width" | "height" | "dy"
                | "fill" | "stroke" | "stroke-width" => true,
                "class" => attr.value.split_whitespace().all(|class| {
                    matches!(class, "shape" | "text")
                        || ["text-", "stroke-", "fill-"]
                            .iter()
                            .any(|p| class.starts_with(p))
                }),
                "style" => attr.value.split(';').all(|property| {
                    matches!(
                        property.split(':').next().unwrap_or_default(),
                        "" | "stroke-width" | "stroke-dasharray" | "text-anchor" | "font-size"
                    )
                }),
                _ => false,
            }
        })
}

fn read_shape(reader: &mut Reader<'_>, mut plain: bool) -> Option<bool> {
    let mut depth = 1usize;
    while depth != 0 {
        match reader.read_event().ok()? {
            Event::Start(event) => {
                depth += 1;
                let element = Element::read(reader, &event)?;
                plain = plain && plain_shape(&element);
            }
            Event::End(_) => depth -= 1,
            Event::Text(event) => {
                frame_xml::text(&event)?;
            }
            Event::CData(_) => {}
            Event::Eof => return None,
            _ => plain = false,
        }
    }
    Some(plain)
}

#[derive(Default)]
struct Shape<'a> {
    markup: &'a str,
    frames: Option<usize>,
    next: Option<usize>,
    reference: String,
}

struct Span {
    range: Range<usize>,
    shape: usize,
}

fn shape_spans<'a>(
    frame: &'a str,
    hash: &str,
    index: usize,
    candidates: &HashMap<String, usize>,
    shapes: &mut [Shape<'a>],
) -> Option<Vec<Span>> {
    let mut start = frame_xml::root_offset(&mut frame_xml::reader(frame), hash)?;
    let mut spans = Vec::new();
    while start < frame.len() {
        let rest = &frame[start..];
        if let Some(trailing) = rest.strip_prefix("</g>") {
            return trailing.trim().is_empty().then_some(spans);
        }

        // A byte-identical subtree was already validated in the first frame.
        if index > 0
            && let Some(class) = rest
                .strip_prefix("<g class=\"")
                .and_then(|s| s.split_once('"'))
            && let Some(&shape) = candidates.get(class.0)
            && shapes[shape].frames == Some(index)
            && rest.starts_with(shapes[shape].markup)
        {
            let end = start + shapes[shape].markup.len();
            spans.push(Span {
                range: start..end,
                shape,
            });
            shapes[shape].frames = Some(index + 1);
            start = end;
            continue;
        }

        let mut reader = frame_xml::reader(rest);
        match reader.read_event().ok()? {
            Event::Start(event) => {
                let element = Element::read(&reader, &event)?;
                let candidate = if element.name == "g"
                    && element.space == Namespace::None
                    && element.attrs.len() == 1
                    && element.attrs[0].name == "class"
                    && element.attrs[0].space == Namespace::None
                {
                    candidates.get(element.attr("class")).copied()
                } else {
                    None
                };
                if let Some(shape) = candidate {
                    if index == 0 && shapes[shape].frames == Some(0) {
                        if read_shape(&mut reader, true)? {
                            let end = start + offset(&reader);
                            shapes[shape].markup = &frame[start..end];
                            shapes[shape].frames = Some(1);
                            spans.push(Span {
                                range: start..end,
                                shape,
                            });
                        }
                    } else {
                        shapes[shape].frames = None;
                        read_shape(&mut reader, false)?;
                    }
                } else {
                    read_shape(&mut reader, false)?;
                }
            }
            Event::Text(event) => {
                frame_xml::text(&event)?;
            }
            Event::Eof => return None,
            _ => {}
        }
        start += offset(&reader);
    }
    None
}

pub(super) fn share(
    root: &TargetDiagram,
    frames: &[&str],
    hash: &str,
) -> Option<(String, Vec<String>)> {
    if frames.len() < 2 {
        return None;
    }
    let first = first_grid_frame(root)?;
    let mut candidates = HashMap::new();
    for shape in first.shapes.iter().flatten().filter(|s| {
        s.icon.is_none()
            && s.link.is_empty()
            && s.tooltip.is_empty()
            && s.pretty_link.as_deref().unwrap_or_default().is_empty()
            && s.classes.is_empty()
            && !s.animated
            && !s.shadow
    }) {
        let class = shape_class(&shape.id);
        let index = candidates.len();
        candidates.entry(class).or_insert(index);
    }
    if candidates.is_empty() {
        return None;
    }
    let mut shapes: Vec<_> = (0..candidates.len())
        .map(|_| Shape {
            frames: Some(0),
            ..Default::default()
        })
        .collect();
    let prefix = format!("{hash}-grid-static-");
    let mut spans = Vec::with_capacity(frames.len());
    for (index, frame) in frames.iter().enumerate() {
        if frame.contains(&prefix) || frame.contains("<style") || frame.contains("<script") {
            return None;
        }
        let row = shape_spans(frame, hash, index, &candidates, &mut shapes)?;
        if row.is_empty() {
            return None;
        }
        spans.push(row);
    }

    // Join shapes only when they are adjacent in the same order in every frame.
    for (i, row) in spans.iter().enumerate() {
        for (j, span) in row.iter().enumerate() {
            let next = row.get(j + 1).filter(|next| {
                span.range.end == next.range.start
                    && shapes[next.shape].frames == Some(frames.len())
            });
            let next = next.map(|span| span.shape);
            let shape = &mut shapes[span.shape];
            if i == 0 {
                shape.next = next;
            } else if shape.next != next {
                shape.next = None;
            }
        }
    }

    let mut definitions = String::new();
    let mut row = spans[0].iter();
    while let Some(first) = row.next() {
        if shapes[first.shape].frames != Some(frames.len()) {
            continue;
        }
        let mut last = first;
        while shapes[last.shape].next.is_some() {
            last = row.next().expect("adjacent stationary shape");
        }
        let markup = &frames[0][first.range.start..last.range.end];
        let id = format!("{prefix}{}", first.range.start);
        let reference = format!("<use href=\"#{id}\"/>");
        let open = format!("<g id=\"{id}\" class=\"{hash}\">");
        if (frames.len() - 1) * markup.len()
            <= frames.len() * reference.len() + open.len() + "</g><defs></defs>".len()
        {
            continue;
        }
        if definitions.is_empty() {
            definitions.push_str("<defs>");
        }
        write!(definitions, "{open}{markup}</g>").unwrap();
        shapes[first.shape].markup = markup;
        shapes[first.shape].reference = reference;
    }
    if definitions.is_empty() {
        return None;
    }
    definitions.push_str("</defs>");

    let reduced = frames
        .iter()
        .zip(spans)
        .map(|(frame, spans)| {
            let mut output = String::new();
            let mut start = 0;
            for span in spans {
                let shape = &shapes[span.shape];
                if !shape.reference.is_empty() {
                    output.push_str(&frame[start..span.range.start]);
                    output.push_str(&shape.reference);
                    start = span.range.start + shape.markup.len();
                }
            }
            output.push_str(&frame[start..]);
            output
        })
        .collect();
    Some((definitions, reduced))
}

#[cfg(test)]
mod tests {
    #[test]
    fn supplied_grid_motion_preserves_the_order_of_stationary_runs() {
        // v0.10.0 d2animate.TestShareStationaryGridShapes.
        let json = br#"{"isFolderOnly":true,"layers":[{"gridMotion":true,"shapes":[{"id":"a"},{"id":"b"},{"id":"c"},{"id":"d","tooltip":"tooltip"},{"id":"e"}]}]}"#;
        let diagram = super::TargetDiagram::decode_json(json).unwrap().unwrap();
        let shape = |class, text: &str| {
            format!(
                r#"<g class="{class}"><g class="shape"><rect width="80" height="40" class="fill-B6" style="stroke-width:2;"/></g><text class="text">{text}</text></g>"#
            )
        };
        let left = shape("YQ==", "Left");
        let neighbor = shape("ZQ==", "Same run");
        let right = shape("Yw==", "Right");
        let interactive = shape("ZA==", "Interactive");
        let frames: Vec<_> = (0..4)
            .map(|i| {
                let moving = shape("Yg==", &format!("Cell {i}"));
                format!(r#"<g class="d2-100 ">{left}{neighbor}{moving}{right}{interactive}</g>"#)
            })
            .collect();
        let sources: Vec<_> = frames.iter().map(String::as_str).collect();
        let (defs, reduced) = super::share(&diagram, &sources, "d2-100").unwrap();
        let doc = roxmltree::Document::parse(&defs).unwrap();
        let runs: Vec<_> = doc
            .root_element()
            .children()
            .filter(roxmltree::Node::is_element)
            .collect();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].children().count(), 2);
        for (mut restored, original) in reduced.into_iter().zip(&frames) {
            for run in &runs {
                let id = run.attribute("id").unwrap();
                let first = run.first_element_child().unwrap().range().start;
                let last = run.last_element_child().unwrap().range().end;
                let markup = &defs[first..last];
                restored = restored.replace(&format!("<use href=\"#{id}\"/>"), markup);
            }
            assert_eq!(&restored, original);
        }

        let duplicate_last = frames[3].replace(&left, &format!("{left}{left}"));
        let missing = frames[3]
            .replace(&left, "")
            .replace(&neighbor, "")
            .replace(&right, "");
        assert!(super::share(&diagram, &[&frames[0], &missing], "d2-100").is_none());
        let (_, reduced) = super::share(
            &diagram,
            &[&frames[0], &frames[1], &frames[2], &duplicate_last],
            "d2-100",
        )
        .unwrap();
        assert!(reduced[3].contains(&format!("{left}{left}")));
    }
}
