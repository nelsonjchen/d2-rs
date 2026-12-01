// SPDX-License-Identifier: MPL-2.0
// Shape compatibility and CSS tracks from d2animate/native_motion.go.

use std::fmt::Write as _;

use d2_rs_math::svg_color::parse_rgba;
use quick_xml::events::Event;

use super::super::svgtext::format_float;
use super::frame_xml::{self, Element, Namespace};
use super::static_shapes::plain_shape;
use crate::target::TargetShape;

pub(super) struct Pose {
    x: f64,
    y: f64,
    paint: Vec<Paint>,
}

impl Pose {
    pub(super) fn paint_matches(&self, other: &Self) -> bool {
        self.paint.len() == other.paint.len()
            && self
                .paint
                .iter()
                .zip(&other.paint)
                .all(|(a, b)| a.property == b.property && a.selector == b.selector)
    }
}

struct Paint {
    selector: String,
    property: &'static str,
    value: String,
}

fn stroke_width(raw: &str) -> Option<String> {
    let value: f64 = raw.strip_suffix("px").unwrap_or(raw).parse().ok()?;
    (value.is_finite() && value >= 0.).then(|| format!("{}px", format_float(value)))
}

fn literal_color(raw: &str) -> Option<String> {
    let [r, g, b, a] = parse_rgba(raw)?;
    let mut hex = format!("#{r:02x}{g:02x}{b:02x}");
    if a != 255 {
        write!(hex, "{a:02x}").unwrap();
    }
    Some(hex)
}

/// The parsed tree must match in element order, labels, theme classes and
/// geometry relative to the shape origin. Only the properties captured in
/// the pose are allowed to differ.
pub(super) fn read(markup: &str, shape: &TargetShape) -> Option<(Pose, String)> {
    let x = shape.pos.x as f64;
    let y = shape.pos.y as f64;
    let mut pose = Pose {
        x,
        y,
        paint: Vec::new(),
    };
    let mut signature = String::new();
    let mut elements: Vec<(String, usize)> = Vec::new();
    let mut reader = frame_xml::reader(markup);
    loop {
        match reader.read_event().ok()? {
            Event::Start(event) => {
                let element = Element::read(&reader, &event)?;
                let selector = if let Some((path, count)) = elements.last_mut() {
                    *count += 1;
                    format!("{path}>:nth-child({count})")
                } else {
                    ">:first-child".to_owned()
                };
                signature.push('<');
                signature.push_str(element.name);
                signature.push('\0');
                if elements.is_empty() {
                    if element.name != "g" || element.space != Namespace::None {
                        return None;
                    }
                    let mut opacity = 1.;
                    for attr in element.attrs {
                        match attr.name {
                            "class" => {}
                            "style" => {
                                opacity = attr.value.strip_prefix("opacity:")?.parse().ok()?;
                                if !(0. ..=1.).contains(&opacity) {
                                    return None;
                                }
                            }
                            _ => return None,
                        }
                    }
                    pose.paint.push(Paint {
                        selector: selector.clone(),
                        property: "opacity",
                        value: format_float(opacity),
                    });
                } else {
                    if !plain_shape(&element) {
                        return None;
                    }
                    let coordinates = match element.name {
                        "rect" | "text" => &["x", "y"][..],
                        "ellipse" => &["cx", "cy"][..],
                        _ => &[],
                    };
                    if coordinates
                        .iter()
                        .any(|&name| element.attr(name).is_empty())
                    {
                        return None;
                    }
                    let class = element.attr("class");
                    for attr in &element.attrs {
                        let mut paint = |property, value| {
                            pose.paint.push(Paint {
                                selector: selector.clone(),
                                property,
                                value,
                            });
                        };
                        signature.push('@');
                        signature.push_str(attr.name);
                        signature.push('\0');
                        match attr.name {
                            "x" | "cx" | "y" | "cy" => {
                                let val: f64 = attr.value.parse().ok()?;
                                if !val.is_finite() {
                                    return None;
                                }
                                let origin = if matches!(attr.name, "x" | "cx") {
                                    x
                                } else {
                                    y
                                };
                                signature.push_str(&format_float(val - origin));
                            }
                            "d" => {
                                // Until path coordinates can be normalized, require
                                // the same origin as well as the same path data.
                                write!(signature, "{x},{y}:{}", attr.value).unwrap();
                            }
                            "stroke-width" => {
                                if let Some(width) = stroke_width(&attr.value) {
                                    paint("stroke-width", width);
                                    signature.push('#');
                                } else {
                                    signature.push_str(&attr.value);
                                }
                            }
                            "style" if element.attr("stroke-width").is_empty() => {
                                for (index, declaration) in attr.value.split(';').enumerate() {
                                    if index != 0 {
                                        signature.push(';');
                                    }
                                    if let Some(width) = declaration
                                        .strip_prefix("stroke-width:")
                                        .and_then(stroke_width)
                                    {
                                        paint("stroke-width", width);
                                        signature.push_str("stroke-width:#");
                                    } else {
                                        signature.push_str(declaration);
                                    }
                                }
                            }
                            "fill" | "stroke" => {
                                let (property, themed) = if attr.name == "fill" {
                                    ("fill", class.contains("fill-"))
                                } else {
                                    ("stroke", class.contains("stroke-"))
                                };
                                if let Some(color) =
                                    (!themed).then(|| literal_color(&attr.value)).flatten()
                                {
                                    paint(property, color);
                                    signature.push('#');
                                } else {
                                    signature.push_str(&attr.value);
                                }
                            }
                            _ => signature.push_str(&attr.value),
                        }
                        signature.push('\0');
                    }
                }
                elements.push((selector, 0));
            }
            Event::End(_) => {
                elements.pop()?;
                signature.push('>');
            }
            Event::Text(event) => {
                signature.push('=');
                signature.push_str(&frame_xml::text(&event)?);
                signature.push('\0');
            }
            Event::CData(event) => {
                signature.push('=');
                signature.push_str(std::str::from_utf8(&event).ok()?);
                signature.push('\0');
            }
            Event::Eof if elements.is_empty() => return Some((pose, signature)),
            _ => return None,
        }
    }
}

pub(super) struct Tick {
    pub percentage: String,
    pub tween: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Value<'a> {
    Translation(f64, f64),
    Paint(&'a str),
}

impl std::fmt::Display for Value<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Translation(x, y) => write!(
                f,
                "translate({}px,{}px)",
                format_float(*x),
                format_float(*y)
            ),
            Self::Paint(literal) => f.write_str(literal),
        }
    }
}

fn write_property(
    css: &mut String,
    name: &str,
    property: &str,
    clock: &[Tick],
    values: &[Value<'_>],
    smooth_paint: bool,
    reduced: bool,
) {
    write!(css, "@keyframes {name}{{").unwrap();
    let mut previous = 0;
    let last = values.len() - 1;
    for (i, (tick, value)) in clock.iter().zip(values).enumerate() {
        let smooth = smooth_paint && tick.tween;
        if i > 0 && i < last {
            if reduced && tick.tween {
                continue;
            }
            if !reduced
                && smooth
                && clock[i - 1].tween
                && values[previous] == *value
                && *value == values[i + 1]
            {
                continue;
            }
        }
        write!(css, "{}{{{property}:{value}", tick.percentage).unwrap();
        if !reduced && !smooth && i < last {
            css.push_str(";animation-timing-function:steps(1,end)");
        }
        css.push('}');
        previous = i;
    }
    css.push('}');
}

pub(super) fn write_tracks(
    css: &mut String,
    prefix: &str,
    clock: &[Tick],
    first: &Pose,
    poses: &[Option<Pose>],
    total: i64,
) -> bool {
    let mut rules: Vec<(&str, Vec<String>)> = Vec::new();
    for track in 0..=first.paint.len() {
        let paint = track.checked_sub(1);
        let (selector, property) = paint.map_or(("", "transform"), |i| {
            (first.paint[i].selector.as_str(), first.paint[i].property)
        });
        let mut values = poses
            .iter()
            .map(|pose| {
                let p = pose.as_ref().unwrap_or(first);
                paint.map_or_else(
                    || Value::Translation(p.x - first.x, p.y - first.y),
                    |i| Value::Paint(&p.paint[i].value),
                )
            })
            .collect::<Vec<_>>();
        if values.iter().all(|value| *value == values[0]) {
            continue;
        }
        values.push(*values.last().unwrap());
        let name = format!("{prefix}-{track}");
        write_property(css, &name, property, clock, &values, paint.is_some(), false);
        write_property(
            css,
            &format!("{name}-still"),
            property,
            clock,
            &values,
            paint.is_some(),
            true,
        );
        if let Some((_, names)) = rules.iter_mut().find(|(path, _)| *path == selector) {
            names.push(name);
        } else {
            rules.push((selector, vec![name]));
        }
    }
    for (selector, names) in &rules {
        write!(css, ".{prefix}{selector}{{animation:").unwrap();
        for (i, name) in names.iter().enumerate() {
            if i > 0 {
                css.push(',');
            }
            write!(css, "{name} {total}ms linear infinite").unwrap();
        }
        write!(
            css,
            "}}@media(prefers-reduced-motion:reduce){{.{prefix}{selector}{{animation:"
        )
        .unwrap();
        for (i, name) in names.iter().enumerate() {
            if i > 0 {
                css.push(',');
            }
            write!(css, "{name}-still {total}ms steps(1,end) infinite").unwrap();
        }
        css.push_str("}}");
    }
    !rules.is_empty()
}
