// SPDX-License-Identifier: MPL-2.0

use std::borrow::Cow;

use quick_xml::NsReader;
use quick_xml::events::{BytesStart, BytesText, Event};
use quick_xml::name::ResolveResult;

pub(super) type Reader<'a> = NsReader<&'a [u8]>;

pub(super) fn reader(source: &str) -> Reader<'_> {
    let mut reader = NsReader::from_str(source);
    reader.config_mut().expand_empty_elements = true;
    reader
}

pub(super) fn offset(reader: &Reader<'_>) -> usize {
    reader.buffer_position() as usize
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Namespace {
    None,
    Svg,
    Xml,
    XLink,
    Unknown,
}

impl Namespace {
    fn classify(result: ResolveResult<'_>) -> Self {
        match result {
            ResolveResult::Unbound => Self::None,
            ResolveResult::Bound(ns) => match ns.into_inner() {
                b"http://www.w3.org/2000/svg" => Self::Svg,
                b"http://www.w3.org/XML/1998/namespace" => Self::Xml,
                b"http://www.w3.org/1999/xlink" => Self::XLink,
                _ => Self::Unknown,
            },
            // D2 emits these fragments inside an SVG that declares xlink.
            ResolveResult::Unknown(prefix) if prefix == b"xlink" => Self::XLink,
            ResolveResult::Unknown(_) => Self::Unknown,
        }
    }
}

pub(super) struct Attribute<'a> {
    pub name: &'a str,
    pub space: Namespace,
    pub value: Cow<'a, str>,
}

pub(super) struct Element<'a> {
    pub name: &'a str,
    pub space: Namespace,
    pub attrs: Vec<Attribute<'a>>,
}

impl<'a> Element<'a> {
    pub fn read(reader: &Reader<'_>, event: &'a BytesStart<'_>) -> Option<Self> {
        let (space, name) = reader.resolve_element(event.name());
        let name = std::str::from_utf8(name.into_inner()).ok()?;
        let space = Namespace::classify(space);
        let attrs = event
            .attributes()
            .map(|attr| {
                let attr = attr.ok()?;
                let (space, name) = reader.resolve_attribute(attr.key);
                let value = attr.decode_and_unescape_value(reader.decoder()).ok()?;
                if attr.value.contains(&b'<') || !valid_xml_chars(&value) {
                    return None;
                }
                Some(Attribute {
                    name: std::str::from_utf8(name.into_inner()).ok()?,
                    space: Namespace::classify(space),
                    value,
                })
            })
            .collect::<Option<_>>()?;
        Some(Self { name, space, attrs })
    }

    pub fn attr(&self, name: &str) -> &str {
        self.attrs
            .iter()
            .find(|attr| attr.name == name && attr.space == Namespace::None)
            .map_or("", |attr| &attr.value)
    }

    pub fn is_frame_root(&self, hash: &str) -> bool {
        self.name == "g"
            && self.space == Namespace::None
            && self.attr("class").trim() == hash
            && self
                .attrs
                .iter()
                .all(|attr| matches!(attr.name, "class" | "width" | "height" | "viewBox"))
    }
}

// Both sharing passes operate on independently rendered frame groups.
pub(super) fn root_offset(reader: &mut Reader<'_>, hash: &str) -> Option<usize> {
    let Event::Start(event) = reader.read_event().ok()? else {
        return None;
    };
    let root = Element::read(reader, &event)?;
    root.is_frame_root(hash).then(|| offset(reader))
}

pub(super) fn text<'a>(event: &'a BytesText<'_>) -> Option<Cow<'a, str>> {
    let text = event.unescape().ok()?;
    valid_xml_chars(&text).then_some(text)
}

pub(super) fn contains_paint_url(value: &str) -> bool {
    value.contains('(')
        && value
            .as_bytes()
            .windows(4)
            .any(|s| s.eq_ignore_ascii_case(b"url("))
}

fn valid_xml_chars(text: &str) -> bool {
    text.chars().all(|c| {
        matches!(c, '\t' | '\n' | '\r' | ' '..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')
    })
}
