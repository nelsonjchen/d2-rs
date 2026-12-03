// SPDX-License-Identifier: MPL-2.0
// Port of d2renderers/d2animate/compact.go.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;
use std::rc::Rc;

use base64::Engine as _;
use quick_xml::events::Event;

use super::frame_xml::{self, Element, Namespace, Reader, offset};

struct Node<'a> {
    open: Cow<'a, str>,
    close: &'a str,
    children: Vec<Node<'a>>,
    geometry: bool,
    candidate: Option<usize>,
    path: Option<usize>,
}

impl<'a> Node<'a> {
    fn new(open: impl Into<Cow<'a, str>>) -> Self {
        Self {
            open: open.into(),
            close: "",
            children: Vec::new(),
            geometry: false,
            candidate: None,
            path: None,
        }
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Scope<'a> {
    Mask,
    Marker { frame: &'a str, object: &'a str },
}

struct Resource<'a> {
    markup: &'a str,
    seen: usize,
    pooled: usize,
    alias: Option<usize>,
}

struct Resources<'a> {
    ids: HashMap<String, Resource<'a>>,
    bodies: HashMap<(Scope<'a>, String), usize>,
    aliases: Vec<String>,
    prefix: String,
}

impl<'a> Resources<'a> {
    fn register(&mut self, id: &str, markup: &'a str) -> Option<()> {
        let resource = match self.ids.get_mut(id) {
            Some(resource) if resource.markup == markup => resource,
            Some(_) => return None,
            None => self.ids.entry(id.to_owned()).or_insert(Resource {
                markup,
                seen: 0,
                pooled: 0,
                alias: None,
            }),
        };
        resource.seen += 1;
        Some(())
    }

    // Keep the first resource under its original ancestors. Share across IDs
    // only when the caller has verified that the resource is self-contained.
    fn take(
        &mut self,
        markup: &'a str,
        id: &str,
        scope: Option<Scope<'a>>,
    ) -> Option<Option<Node<'a>>> {
        let attr = format!(" id=\"{id}\"");
        let (before, after) = markup.split_once(&attr)?;
        let resource = self.ids.get_mut(id)?;
        resource.pooled += 1;
        if resource.alias.is_some() {
            return Some(None);
        }
        let alias = self.aliases.len();
        if let Some(scope) = scope {
            let previous = self
                .bodies
                .entry((scope, [before, after].concat()))
                .or_insert(alias);
            if *previous != alias {
                resource.alias = Some(*previous);
                return Some(None);
            }
        }
        let name = indexed_id(&self.prefix, alias);
        let node = Node::new(format!("{before} id=\"{name}\"{after}"));
        self.aliases.push(name);
        resource.alias = Some(alias);
        Some(Some(node))
    }

    // Rewrite local references in attributes while copying the label text verbatim.
    fn rewrite_refs(&self, raw: &str) -> Option<String> {
        if !raw.contains('#') {
            return None;
        }
        let mut output = String::new();
        let mut start = 0;
        let mut in_tag = false;
        let mut value_start = 0;
        let mut quote = None;
        for (i, byte) in raw.bytes().enumerate() {
            if !in_tag {
                in_tag = byte == b'<';
                continue;
            }
            let Some(delimiter) = quote else {
                match byte {
                    b'>' => in_tag = false,
                    b'"' | b'\'' => {
                        quote = Some(byte);
                        value_start = i + 1;
                    }
                    _ => {}
                }
                continue;
            };
            if byte == delimiter {
                quote = None;
            }
            if byte != b'#' {
                continue;
            }
            let length = raw[i + 1..]
                .bytes()
                .take_while(|&b| fragment_byte(b))
                .count();
            let end = i + 1 + length;
            let prefix = &raw[value_start..i];
            let before_quote = &raw[..value_start - 1];
            let href = || {
                before_quote
                    .trim_end_matches(xml_whitespace)
                    .strip_suffix('=')
                    .is_some_and(|name| name.trim_end_matches(xml_whitespace).ends_with("href"))
            };
            if let Some(alias) = self
                .ids
                .get(&raw[i + 1..end])
                .and_then(|resource| resource.alias)
                && (matches!(prefix, "url(" | "url('" | "url(\"") || (prefix.is_empty() && href()))
            {
                output.push_str(&raw[start..i + 1]);
                output.push_str(&self.aliases[alias]);
                start = end;
            }
        }
        if start == 0 {
            return None;
        }
        output.push_str(&raw[start..]);
        Some(output)
    }
}

fn xml_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn fragment_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':')
}

fn valid_fragment(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(fragment_byte)
}

fn canonical_url(value: &str) -> bool {
    let Some(id) = value.strip_prefix("url(").and_then(|s| s.strip_suffix(')')) else {
        return false;
    };
    let id = id
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| id.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .unwrap_or(id);
    id.strip_prefix('#').is_some_and(valid_fragment)
}

fn numeric_id(id: &str, prefix: &str, allow_dash: bool) -> bool {
    id.strip_prefix(prefix).is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|b| b.is_ascii_digit() || allow_dash && b == b'-')
    })
}

fn native_gradient(id: &str) -> bool {
    id.strip_prefix("grad-").is_some_and(|suffix| {
        suffix.len() == 40
            && suffix
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn native_id(element: &str, id: &str) -> bool {
    match element {
        "mask" => numeric_id(id, "d2-", false),
        "linearGradient" | "radialGradient" => native_gradient(id),
        "pattern" | "path" => id.starts_with("pencil-d2-"),
        "marker" => numeric_id(id, "mk-d2-", true),
        _ => false,
    }
}

pub(super) fn safe_paint_element(element: &Element<'_>, opening: &str) -> bool {
    if !matches!(element.space, Namespace::None | Namespace::Svg)
        || !matches!(
            element.name,
            "g" | "svg"
                | "path"
                | "rect"
                | "ellipse"
                | "circle"
                | "polygon"
                | "polyline"
                | "line"
                | "text"
                | "tspan"
                | "use"
                | "defs"
                | "linearGradient"
                | "radialGradient"
                | "stop"
                | "mask"
                | "clipPath"
                | "marker"
                | "pattern"
        )
    {
        return false;
    }
    element.attrs.iter().all(|attr| {
        let value = attr.value.as_ref();
        let is_url = super::frame_xml::contains_paint_url(value);
        let allowed_namespace = matches!(attr.space, Namespace::None | Namespace::Xml)
            || (attr.space == Namespace::XLink && attr.name == "href");
        if value.contains('\\')
            || ((is_url || attr.name == "href") && opening.contains('&'))
            || (is_url && !canonical_url(value))
            || !allowed_namespace
        {
            return false;
        }
        match attr.name {
            "id" => native_id(element.name, value),
            "style" => value.split(';').all(|declaration| {
                matches!(
                    declaration.split(':').next().unwrap_or_default().trim(),
                    "" | "stroke-width"
                        | "stroke-dasharray"
                        | "stroke-dashoffset"
                        | "stroke-linecap"
                        | "stroke-linejoin"
                        | "text-anchor"
                        | "font-size"
                        | "font-weight"
                        | "opacity"
                        | "user-select"
                        | "clip-path"
                )
            }),
            "class" => !value.contains("animated"),
            "href" => value.strip_prefix('#').is_some_and(valid_fragment),
            "aria-hidden"
            | "d"
            | "points"
            | "x"
            | "y"
            | "dx"
            | "dy"
            | "x1"
            | "x2"
            | "y1"
            | "y2"
            | "r"
            | "rx"
            | "ry"
            | "cx"
            | "cy"
            | "width"
            | "height"
            | "viewBox"
            | "overflow"
            | "transform"
            | "fill"
            | "fill-rule"
            | "fill-opacity"
            | "stroke"
            | "stroke-width"
            | "stroke-linejoin"
            | "stroke-linecap"
            | "stroke-opacity"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "offset"
            | "stop-color"
            | "stop-opacity"
            | "gradientTransform"
            | "gradientUnits"
            | "fx"
            | "fy"
            | "mask"
            | "maskUnits"
            | "maskContentUnits"
            | "clip-path"
            | "clip-rule"
            | "marker-end"
            | "marker-start"
            | "markerUnits"
            | "markerWidth"
            | "markerHeight"
            | "refX"
            | "refY"
            | "orient"
            | "patternUnits"
            | "patternTransform"
            | "font-size"
            | "text-anchor"
            | "space"
            | "opacity"
            | "lengthAdjust"
            | "textLength"
            | "preserveAspectRatio" => true,
            _ => false,
        }
    })
}

fn native_graphics_class(class: &str) -> bool {
    class.split_whitespace().all(|word| {
        matches!(word, "shape" | "connection")
            || ["fill-", "stroke-", "sketch-overlay-"]
                .iter()
                .any(|prefix| word.starts_with(prefix))
    })
}

fn native_connection_class(class: &str) -> bool {
    let Ok(id) = base64::engine::general_purpose::URL_SAFE.decode(class) else {
        return false;
    };
    let Ok(id) = std::str::from_utf8(&id) else {
        return false;
    };
    id.contains('(')
        && id
            .strip_suffix(']')
            .and_then(|id| id.rsplit_once(")["))
            .is_some_and(|(_, index)| {
                !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit())
            })
}

struct FrameParser<'a, 'r> {
    reader: Reader<'a>,
    source: &'a str,
    frame: &'a str,
    connection: Option<&'a str>,
    resources: &'r mut Resources<'a>,
}

impl<'a> FrameParser<'a, '_> {
    fn node(
        &mut self,
        element: &Element<'_>,
        start: usize,
        depth: usize,
        collect: bool,
        protected: bool,
    ) -> Option<Option<Node<'a>>> {
        let opening = &self.source[start..offset(&self.reader)];
        if depth > 128 || !safe_paint_element(element, opening) {
            return None;
        }
        let class = element.attr("class");
        let protected =
            protected || (element.name == "g" && class.split_whitespace().nth(1).is_some());
        if depth == 1 {
            self.connection = (element.name == "g"
                && element.attrs.len() == 1
                && !protected
                && native_connection_class(class))
            .then_some(opening);
        }
        let mut node = Node::new(opening);
        let id = element.attr("id");
        node.geometry = !protected
            && match element.name {
                "rect" | "path" | "circle" | "ellipse" | "line" | "polyline" | "polygon" => {
                    id.is_empty() && native_graphics_class(class)
                }
                "g" => class == "shape",
                _ => false,
            };
        let group = matches!(element.name, "g" | "svg");
        let gradient_defs = collect && element.name == "defs" && element.attrs.is_empty();
        let mut mask = depth == 1 && element.name == "mask" && id.starts_with("d2-");
        let mut marker = collect && element.name == "marker" && id.starts_with("mk-d2-");
        let mut simple_marker = marker && depth == 2 && self.connection.is_some();
        let child_scope = collect && group;
        let mut child_count = 0;
        let mut gradient = None;
        loop {
            let before = offset(&self.reader);
            match self.reader.read_event().ok()? {
                Event::Start(event) => {
                    let child = Element::read(&self.reader, &event)?;
                    let parsed = self.node(&child, before, depth + 1, child_scope, protected)?;
                    child_count += 1;
                    let fill = child.attr("fill");
                    marker &=
                        parsed.is_some() && !fill.is_empty() && child.attr("style").is_empty();
                    let plain = parsed
                        .as_ref()
                        .is_some_and(|n| n.geometry && n.close.is_empty());
                    simple_marker &= plain && !fill.contains('(');
                    node.geometry &= group && plain;
                    if group && let Some(parsed) = parsed {
                        node.children.push(parsed);
                    }
                    if gradient_defs
                        && child_count == 1
                        && matches!(child.name, "linearGradient" | "radialGradient")
                        && native_gradient(child.attr("id"))
                    {
                        gradient = Some(child.attr("id").to_owned());
                    }
                    mask &= child.name == "rect"
                        && child.attr("class").is_empty()
                        && child.attr("style").is_empty()
                        && is_simple_mask_fill(fill);
                }
                Event::End(_) => {
                    let end = offset(&self.reader);
                    let raw = &self.source[start..end];
                    if !id.is_empty() {
                        self.resources.register(id, raw)?;
                    }
                    if child_count == 1
                        && let Some(gradient) = gradient
                    {
                        return self.resources.take(raw, &gradient, None);
                    }
                    if (mask || marker) && child_count > 0 {
                        let scope = if mask && !protected {
                            Some(Scope::Mask)
                        } else if marker && simple_marker {
                            self.connection.map(|object| Scope::Marker {
                                frame: self.frame,
                                object,
                            })
                        } else {
                            None
                        };
                        return self.resources.take(raw, id, scope);
                    }
                    if group {
                        node.close = &self.source[before..end];
                    } else {
                        node.open = Cow::Borrowed(raw);
                    }
                    return Some(Some(node));
                }
                Event::Text(event) => {
                    let data = frame_xml::text(&event)?;
                    if group && !data.trim().is_empty() {
                        return None;
                    }
                }
                _ => return None,
            }
        }
    }
}

fn parse_frame<'a>(src: &'a str, hash: &str, resources: &mut Resources<'a>) -> Option<Node<'a>> {
    if src.contains("<![CDATA[") {
        return None;
    }
    let mut reader = frame_xml::reader(src);
    let Event::Start(event) = reader.read_event().ok()? else {
        return None;
    };
    let element = Element::read(&reader, &event)?;
    if !element.is_frame_root(hash) {
        return None;
    }
    let mut parser = FrameParser {
        frame: &src[..offset(&reader)],
        reader,
        source: src,
        connection: None,
        resources,
    };
    let node = parser.node(&element, 0, 0, true, false)??;
    matches!(parser.reader.read_event().ok()?, Event::Eof).then_some(node)
}

fn path_data(markup: &str) -> Option<Range<usize>> {
    if !markup.starts_with("<path ") || !markup.ends_with("/>") {
        return None;
    }
    let start = markup.find(" d=\"")?;
    let end = start + 4 + markup[start + 4..].find('"')? + 1;
    Some(start..end)
}

struct Graphic<'a> {
    markup: Rc<Cow<'a, str>>,
    count: usize,
    id: Option<usize>,
}

struct Graphics<'a> {
    index: HashMap<Rc<Cow<'a, str>>, usize>,
    items: Vec<Graphic<'a>>,
    prefix: String,
    definitions: Vec<String>,
    ids: Vec<String>,
}

impl<'a> Graphics<'a> {
    fn count(&mut self, key: Cow<'a, str>) -> usize {
        if let Some(&index) = self.index.get(&key) {
            self.items[index].count += 1;
            return index;
        }
        let markup = Rc::new(key);
        let index = self.items.len();
        self.index.insert(Rc::clone(&markup), index);
        self.items.push(Graphic {
            markup,
            count: 1,
            id: None,
        });
        index
    }

    fn collect(&mut self, node: &mut Node<'a>, resources: &Resources<'a>) {
        if let Some(rewritten) = resources.rewrite_refs(&node.open) {
            node.open = Cow::Owned(rewritten);
        }
        for child in &mut node.children {
            self.collect(child, resources);
        }
        if !node.geometry {
            return;
        }
        if node.close.is_empty() {
            node.candidate = Some(self.count(node.open.clone()));
            if let Some(range) = path_data(&node.open)
                && !node.open.contains(" x=")
                && !node.open.contains(" y=")
            {
                let data = format!("<path{}/>", &node.open[range]);
                if data != node.open {
                    node.path = Some(self.count(data.into()));
                }
            }
        } else {
            let mut markup = String::from("<g>");
            for child in &node.children {
                let Some(index) = child.candidate else { return };
                markup.push_str(&self.items[index].markup);
            }
            markup.push_str("</g>");
            node.candidate = Some(self.count(markup.into()));
        }
    }

    fn reference(&mut self, candidate: usize, replaced: usize) -> Option<&str> {
        let item = &mut self.items[candidate];
        if let Some(index) = item.id {
            return Some(&self.ids[index]);
        }
        if item.count < 2 {
            return None;
        }
        let index = self.ids.len();
        let id = indexed_id(&self.prefix, index);
        let use_len = "<use href=\"#\" xlink:href=\"#\"/>".len() + 2 * id.len();
        let overhead = item.markup.len() + " id=\"\"".len() + id.len();
        if item.count * replaced.saturating_sub(use_len) <= overhead {
            return None;
        }
        let markup = item.markup.as_ref();
        let split = markup
            .find([' ', '/', '>'])
            .expect("native geometry opening tag");
        self.definitions.push(format!(
            "{} id=\"{id}\"{}",
            &markup[..split],
            &markup[split..]
        ));
        self.ids.push(id);
        item.id = Some(index);
        Some(&self.ids[index])
    }

    fn write(&mut self, output: &mut String, node: &Node<'a>) {
        if let Some(candidate) = node.candidate {
            let replaced = self.items[candidate].markup.len();
            if let Some(id) = self.reference(candidate, replaced) {
                if !node.close.is_empty() {
                    output.push_str(&node.open);
                }
                write!(
                    output,
                    "<use href=\"#{id}\" xlink:href=\"#{id}\"/>{}",
                    node.close
                )
                .unwrap();
                return;
            }
            if let Some(path) = node.path
                && let Some(range) = path_data(&node.open)
                && let Some(id) = self.reference(path, range.len())
            {
                write!(
                    output,
                    "<use href=\"#{id}\" xlink:href=\"#{id}\"{}{}",
                    &node.open["<path".len()..range.start],
                    &node.open[range.end..]
                )
                .unwrap();
                return;
            }
        }
        output.push_str(&node.open);
        for child in &node.children {
            self.write(output, child);
        }
        output.push_str(node.close);
    }
}

fn indexed_id(prefix: &str, index: usize) -> String {
    format!("{prefix}{}", base36(index))
}

fn base36(mut number: usize) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut digits = [0u8; usize::BITS as usize];
    let mut start = digits.len();
    loop {
        start -= 1;
        digits[start] = DIGITS[number % 36];
        number /= 36;
        if number == 0 {
            break;
        }
    }
    std::str::from_utf8(&digits[start..]).unwrap().to_owned()
}

pub(super) fn share(frames: &[&str], hash: &str) -> Option<(String, Vec<String>)> {
    if frames.len() < 2 {
        return None;
    }
    let prefix = match hash.strip_prefix("d2-").and_then(|n| n.parse::<u32>().ok()) {
        Some(number) => indexed_id("d2x", number as usize),
        None => hash.to_owned(),
    };
    let mut resources = Resources {
        ids: HashMap::new(),
        bodies: HashMap::new(),
        aliases: Vec::new(),
        prefix: format!("{prefix}r"),
    };
    let mut graphics = Graphics {
        index: HashMap::new(),
        items: Vec::new(),
        prefix: format!("{prefix}u"),
        definitions: Vec::new(),
        ids: Vec::new(),
    };
    let mut roots = Vec::with_capacity(frames.len());
    for frame in frames {
        if frame.contains(&resources.prefix) || frame.contains(&graphics.prefix) {
            return None;
        }
        roots.push(parse_frame(frame, hash, &mut resources)?);
    }
    // Keep any same-ID definition in its original position if one occurrence
    // relies on ancestors we could not verify.
    if resources
        .ids
        .values()
        .any(|r| r.pooled != 0 && r.pooled != r.seen)
    {
        return None;
    }
    for root in &mut roots {
        graphics.collect(root, &resources);
    }
    let reduced: Vec<_> = roots
        .iter()
        .map(|root| {
            let mut output = String::new();
            graphics.write(&mut output, root);
            output
        })
        .collect();
    let mut defs = String::new();
    if !graphics.definitions.is_empty() {
        write!(defs, "<defs><g class=\"{hash}\">").unwrap();
        for definition in graphics.definitions {
            defs.push_str(&definition);
        }
        defs.push_str("</g></defs>");
    }
    let source_size = frames.iter().map(|frame| frame.len()).sum::<usize>();
    let output_size = reduced.iter().map(String::len).sum::<usize>();
    (defs.len() + output_size < source_size).then_some((defs, reduced))
}

/// d2animate.isSimpleMaskFill: native masks use white and black, including
/// translucent black for connection label cutouts.
fn is_simple_mask_fill(fill: &str) -> bool {
    if matches!(fill, "white" | "black") {
        return true;
    }
    let Some(alpha) = fill
        .strip_prefix("rgba(0,0,0,")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    !alpha.contains(['_', 'e', 'E', '+', '-'])
        && alpha.parse::<f64>().is_ok_and(|a| (0.0..=1.0).contains(&a))
}

#[cfg(test)]
mod tests {
    use super::share;

    #[test]
    fn shared_paints_and_path_keep_frame_widths_and_literal_labels() {
        // v0.10.0 d2animate.TestShareFrameGraphics.
        let hash = "d2-100";
        let path = format!("M0 0{}", " L1 1".repeat(80));
        let gradient = format!("grad-{}", "a".repeat(40));
        let derived = format!("grad-{}", "b".repeat(40));
        let label = format!("<text>#{gradient}</text>");
        let resources = format!(
            r##"<defs><linearGradient id="{gradient}"><stop offset="0" stop-color="red"/></linearGradient></defs><defs><linearGradient id="{derived}" xlink:href = "#{gradient}"/></defs><mask id="d2-100" maskUnits="userSpaceOnUse"><rect fill="white" width="500" height="400"/><rect fill="rgba(0,0,0,0.75)" x="10" y="10" width="40" height="20"/></mask>"##
        );
        let frames: Vec<_> = (0..8)
            .map(|width| format!(
                r#"<g class="{hash} " viewBox="0 0 500 400">{resources}<g class="authored">{label}<path d="{path}" fill="url('#{derived}')" mask="url(#d2-100)" stroke-width="{width}"/>{label}</g></g>"#
            ))
            .collect();
        let sources: Vec<_> = frames.iter().map(String::as_str).collect();
        let (defs, reduced) = share(&sources, hash).unwrap();
        assert_eq!(defs.matches(&path).count(), 1);
        assert_eq!(reduced.concat().matches("<linearGradient ").count(), 2);
        assert_eq!(reduced.concat().matches("<mask ").count(), 1);
        for (width, frame) in reduced.iter().enumerate() {
            assert_eq!(frame.matches(&label).count(), 2);
            assert!(frame.contains(&format!(r#"class="authored">{label}<use "#)));
            assert!(frame.contains(&format!(r#"stroke-width="{width}"/>{label}"#)));
            assert!(frame.contains("url('#d2x2sr1')"));
            assert!(frame.contains("url(#d2x2sr2)"));
        }
        let svg = format!(
            r#"<svg xmlns:xlink="http://www.w3.org/1999/xlink">{defs}{}</svg>"#,
            reduced.concat()
        );
        let doc = roxmltree::Document::parse(&svg).unwrap();
        let nodes: Vec<_> = doc
            .descendants()
            .filter(roxmltree::Node::is_element)
            .collect();
        let ids: std::collections::HashSet<_> =
            nodes.iter().filter_map(|n| n.attribute("id")).collect();
        assert_eq!(
            ids.len(),
            nodes.iter().filter(|n| n.has_attribute("id")).count()
        );
        for attr in nodes.iter().flat_map(|n| n.attributes()) {
            if matches!(attr.name(), "href" | "fill" | "mask")
                && let Some((_, reference)) = attr.value().split_once('#')
            {
                assert!(ids.contains(reference.trim_end_matches(['\x27', ')'])));
            }
        }
    }

    #[test]
    fn frames_with_live_links_or_noncanonical_references_keep_the_original_tree() {
        let start = format!(
            r#"<g class="d2-100"><g class="shape"><path d="M0 0{}"/></g>"#,
            " L1 1".repeat(80)
        );
        let simple = format!("{start}</g>");
        assert!(share(&[simple.as_str(); 3], "d2-100").is_some());
        for extra in [
            r#"<a href="https://example.org/"><text>Link</text></a>"#,
            r#"<use href="&#35;target"/>"#,
            r#"<rect fill="url( #target )"/>"#,
            r#"<style>g:nth-child(2){fill:red}</style>"#,
            r#"<mask id="d2-10"><rect fill="black"/></mask><mask id="d2-10"><rect fill="white"/></mask>"#,
        ] {
            let frame = format!("{start}{extra}</g>");
            assert!(
                share(&[&simple, &simple, &frame], "d2-100").is_none(),
                "{extra}"
            );
        }
    }

    #[test]
    fn markers_share_only_between_matching_native_connection_groups() {
        // v0.10.0 d2animate.TestConnectionMarkerScopes.
        let edge = "KHggLSZndDsgeSlbMF0=";
        let marker = |id, attributes| {
            format!(
                r#"<marker id="mk-d2-{id}"><path d="M0 0L10 5 0 10Z" fill="red"{attributes}/></marker><path marker-end="url(#mk-d2-{id})" d="M0 0L100 100"/>"#
            )
        };
        let group = |class, child| format!(r#"<g class="{class}">{child}</g>"#);
        let tagged = format!("{edge} author-class");
        let frame = |id, width| {
            format!(
                r#"<g class="d2-100" width="{width}">{}{}<g fill="blue">{}</g>{}{}</g>"#,
                group(edge, marker(id, "")),
                group(&tagged, marker(id + 1, "")),
                group(edge, marker(id + 2, "")),
                group(edge, marker(id + 3, r#" id="pencil-d2-name""#)),
                group("foreign", marker(id + 4, "")),
            )
        };
        let first = frame(10, 100);
        let same = frame(20, 100);
        let different_view = frame(30, 200);
        let (_, frames) = share(&[&first, &same, &different_view], "d2-100").unwrap();
        assert_eq!(frames.concat().matches("<marker ").count(), 14);
    }
}
