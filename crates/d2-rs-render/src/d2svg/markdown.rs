// SPDX-License-Identifier: MPL-2.0
// Port of D2 v0.9.0 d2renderers/d2svg/markdown.go (markdownRenderer) over
// lib/textmeasure LayoutMarkdown and MarkdownLayout.SVG
// (lib/textmeasure/markdown_svg.go), which live in the submodules below.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use ruler::FontFamily;

use super::animate::underline;
use super::color;
use super::element::{ThemableElement, Theme, resolve_theme_color};
use super::geo::{Point, go_fnmsub};
use super::svgtext::{escape_text, format_float};
use crate::target::{TargetConnection, TargetMarkdownStrike, TargetShape};

use d2_rs_text::markdown::html_tree as dom;
#[path = "markdown/measure.rs"]
mod measure;
#[path = "markdown/paint.rs"]
mod paint;
#[path = "markdown/ruler.rs"]
pub(crate) mod ruler;

pub(crate) use paint::MarkdownLayout;
use paint::{ColorRole, PrimitiveKind};

/// textmeasure.MarkdownSVGPaint.
#[derive(Clone, Debug, Default)]
struct SvgPaint {
    class: String,
    color: String,
}

/// d2fonts family names as the d2target diagram stores them.
fn family_from_name(name: Option<&str>, default: FontFamily) -> Result<FontFamily, String> {
    match name {
        None | Some("") => Ok(default),
        Some("SourceSansPro") => Ok(FontFamily::SourceSansPro),
        Some("SourceCodePro") => Ok(FontFamily::SourceCodePro),
        Some("HandDrawn") => Ok(FontFamily::HandDrawn),
        Some("custom") => Ok(FontFamily::Custom),
        Some("customMono") => Ok(FontFamily::CustomMono),
        Some(other) => Err(format!("unsupported: markdown font family {other:?}")),
    }
}

/// d2svg.markdownRenderer.
pub(crate) struct MarkdownRenderer<'t> {
    font_family: Option<String>,
    mono_font_family: Option<String>,
    inline_theme: Option<&'t Theme>,
    ruler: ruler::Ruler,
    corpus: String,
}

impl<'t> MarkdownRenderer<'t> {
    pub(crate) fn new(
        font_family: Option<&str>,
        mono_font_family: Option<&str>,
        inline_theme: Option<&'t Theme>,
    ) -> Self {
        Self {
            font_family: font_family.map(str::to_owned),
            mono_font_family: mono_font_family.map(str::to_owned),
            inline_theme,
            ruler: ruler::Ruler::new(),
            corpus: String::new(),
        }
    }

    pub(crate) fn set_custom_fonts(&mut self, fonts: &d2_rs_text::d2fonts::CustomFonts) {
        self.ruler.set_custom_fonts(fonts);
        if !fonts.regular.is_empty()
            && self.font_family.as_deref().unwrap_or("SourceSansPro") == "SourceSansPro"
        {
            self.font_family = Some("custom".into());
        }
        if !fonts.mono.is_empty()
            && self.mono_font_family.as_deref().unwrap_or("SourceCodePro") == "SourceCodePro"
        {
            self.mono_font_family = Some("customMono".into());
        }
    }

    /// markdownRenderer.inlineTheme (renderPositionedTooltip paints with it).
    pub(crate) fn inline_theme(&self) -> Option<&'t Theme> {
        self.inline_theme
    }

    /// markdownRenderer.layout.
    pub(crate) fn layout(
        &mut self,
        markdown: &str,
        font_name: &str,
        font_size: i64,
    ) -> Result<MarkdownLayout, String> {
        self.layout_label(markdown, font_name, font_size, None)
    }

    fn layout_label(
        &mut self,
        markdown: &str,
        font_name: &str,
        font_size: i64,
        strike: Option<&TargetMarkdownStrike>,
    ) -> Result<MarkdownLayout, String> {
        let mut font_family =
            family_from_name(self.font_family.as_deref(), FontFamily::SourceSansPro)?;
        let mono_font_family =
            family_from_name(self.mono_font_family.as_deref(), FontFamily::SourceCodePro)?;
        if font_name.eq_ignore_ascii_case("mono") {
            font_family = mono_font_family;
        } else if !font_name.is_empty() && !font_name.eq_ignore_ascii_case("default") {
            // fontToFamily(strings.ToLower(fontName)) over D2_FONT_TO_FAMILY.
            match font_name.to_lowercase().as_str() {
                "default" => font_family = FontFamily::SourceSansPro,
                "mono" => font_family = FontFamily::SourceCodePro,
                _ => {}
            }
        }
        let mut layout = |source: &str| {
            paint::layout_markdown(
                source,
                &mut self.ruler,
                font_family,
                mono_font_family,
                font_size,
            )
        };
        let layout = match strike {
            Some(strike) if strike.progress.0 <= 0.0 => layout(&strike.from)?,
            Some(strike) if strike.progress.0 < 1.0 => {
                let previous = strike
                    .from
                    .contains(['~', '<'])
                    .then(|| layout(&strike.from))
                    .transpose()?;
                if previous.is_some() && !markdown.contains(['~', '<']) {
                    paint::tween_strike(previous, None, strike.progress.0)
                } else {
                    let current = layout(markdown)?;
                    paint::tween_strike(previous, Some(current), strike.progress.0)
                }
            }
            _ => layout(markdown)?,
        };
        self.corpus.push_str(&layout.corpus);
        Ok(layout)
    }

    /// markdownRenderer.render.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render(
        &self,
        layout: &MarkdownLayout,
        x: f64,
        y: f64,
        width: i64,
        height: i64,
        foreground: &str,
        background: &str,
        disable_links: bool,
        underline: bool,
        underline_progress: Option<f64>,
        defined: &mut BTreeSet<String>,
    ) -> String {
        let mut out = format!(
            r#"<svg x="{}" y="{}" width="{width}" height="{height}" viewBox="0 0 {width} {height}" overflow="hidden">"#,
            format_float(x),
            format_float(y),
        );
        if !background.is_empty() && background != "none" && background != "transparent" {
            let mut el = ThemableElement::new("rect", self.inline_theme);
            el.width = width as f64;
            el.height = height as f64;
            el.fill = background.to_owned();
            out.push_str(&el.render());
        }
        let foreground =
            color::paint_in_box(&mut out, defined, foreground, 0.0, 0.0, width, height);
        let role_paint = |role: ColorRole| -> SvgPaint {
            match role {
                ColorRole::None => SvgPaint::default(),
                ColorRole::Foreground => self.paint(&foreground, "fill"),
                ColorRole::ForegroundStroke => self.paint(&foreground, "stroke"),
                ColorRole::Muted => self.paint("N2", "fill"),
                ColorRole::MutedStroke => self.paint("N2", "stroke"),
                ColorRole::Accent => self.paint("B2", "fill"),
                ColorRole::Border => self.paint("B1", "fill"),
                ColorRole::BorderMuted => self.paint("B2", "fill"),
                ColorRole::Canvas => self.paint("N7", "fill"),
                ColorRole::CanvasSubtle | ColorRole::NeutralMuted => self.paint("N6", "fill"),
            }
        };
        out.push_str(&layout_svg(
            layout,
            &role_paint,
            disable_links,
            underline,
            underline_progress,
            super::stylesheet::uses_default_stylesheet(),
        ));
        out.push_str("</svg>");
        out
    }

    fn paint(&self, value: &str, property: &str) -> SvgPaint {
        let value = if value.is_empty() { "N1" } else { value };
        if color::is_theme_color(value) {
            let mut paint = SvgPaint {
                class: format!("{property}-{value}"),
                color: String::new(),
            };
            if let Some(theme) = self.inline_theme {
                paint.color = resolve_theme_color(theme, value).to_owned();
            }
            return paint;
        }
        if color::is_gradient(value) {
            return SvgPaint {
                class: String::new(),
                color: format!("url('#{}')", color::unique_gradient_id(value)),
            };
        }
        SvgPaint {
            class: String::new(),
            color: value.to_owned(),
        }
    }
    /// markdownRenderer.fillPaint. Class is the stylesheet token; color is the
    /// attribute value, including a paintInBox URL.
    pub(super) fn fill_paint(&self, value: &str) -> (String, String) {
        let paint = self.paint(value, "fill");
        (paint.class, paint.color)
    }

    /// drawShape's Markdown label: markdown.layout + markdown.render.
    pub(crate) fn render_shape_label(
        &mut self,
        s: &TargetShape,
        label_tl: Point,
        sketch: bool,
        defined: &mut BTreeSet<String>,
    ) -> Result<String, String> {
        let layout = self.layout_label(
            &s.label,
            &s.font_family,
            s.font_size,
            s.markdown_strike.as_deref(),
        )?;
        Ok(self.render(
            &layout,
            label_tl.x,
            label_tl.y,
            s.label_width,
            s.label_height,
            &s.get_font_color(),
            &super::sketch::markdown_background(s, sketch),
            !s.link.is_empty(),
            s.underline,
            s.underline_progress.map(|value| value.0),
            defined,
        ))
    }

    /// drawConnection's Markdown label.
    pub(crate) fn render_connection_label(
        &mut self,
        c: &TargetConnection,
        label_tl: Point,
        defined: &mut BTreeSet<String>,
    ) -> Result<String, String> {
        let layout = self.layout_label(
            &c.label,
            &c.font_family,
            c.font_size,
            c.markdown_strike.as_deref(),
        )?;
        Ok(self.render(
            &layout,
            label_tl.x,
            label_tl.y,
            c.label_width,
            c.label_height,
            &c.get_font_color(),
            c.fill_str(),
            !c.link.is_empty(),
            c.underline,
            c.underline_progress.map(|value| value.0),
            defined,
        ))
    }

    /// markdownRenderer.generatedCorpus.
    pub(crate) fn generated_corpus(&self) -> String {
        self.corpus.clone()
    }
}

/// textmeasure.mdFloat. MarkdownLayout.SVG trims this when CompactNumbers is set.
fn md_float(v: f64) -> String {
    let v = if v.abs() < 0.0005 { 0.0 } else { v };
    format!("{v:.3}")
}

/// MarkdownLayout.SVG number format. CompactNumbers trims trailing zeros from mdFloat.
fn md_number(v: f64, compact: bool) -> String {
    let formatted = md_float(v);
    if !compact {
        return formatted;
    }
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-" {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// textmeasure.SafeMarkdownLink. The shared classifier unescapes HTML
/// entities and percent-decodes, up to 8 passes, before Goldmark's check.
fn safe_markdown_link(link: &str) -> &str {
    d2_rs_text::markdown::link_safety::safe_markdown_link(link)
}

/// MarkdownLayout.SVG with d2svg's role paints and the default font classes.
fn layout_svg(
    layout: &MarkdownLayout,
    role_paint: &dyn Fn(ColorRole) -> SvgPaint,
    disable_links: bool,
    underline: bool,
    underline_progress: Option<f64>,
    compact: bool,
) -> String {
    let num = |v: f64| md_number(v, compact);
    let mut out = String::from(r#"<g class="md md-native">"#);
    for p in &layout.primitives {
        let mut classes: Vec<&str> = Vec::new();
        let fill_paint = role_paint(p.fill_role);
        let stroke_paint = role_paint(p.stroke_role);
        if p.kind == PrimitiveKind::Text {
            classes.push("md-text");
            classes.push(p.font.class());
        }
        if !fill_paint.class.is_empty() {
            classes.push(&fill_paint.class);
        }
        if !stroke_paint.class.is_empty() {
            classes.push(&stroke_paint.class);
        }
        let class_attr = if classes.is_empty() {
            String::new()
        } else {
            format!(r#" class="{}""#, escape_text(&classes.join(" ")))
        };
        let mut fill = fill_paint.color.clone();
        let mut stroke = stroke_paint.color.clone();
        let link = safe_markdown_link(&p.link);
        let linked = !link.is_empty() && !disable_links;
        if linked {
            let escaped = escape_text(link);
            write!(out, r#"<a href="{escaped}" xlink:href="{escaped}">"#).unwrap();
            if !p.link_title.is_empty() {
                write!(out, "<title>{}</title>", escape_text(&p.link_title)).unwrap();
            }
        }
        match p.kind {
            PrimitiveKind::Rect => {
                write!(
                    out,
                    r#"<rect x="{}" y="{}" width="{}" height="{}" rx="{}"{class_attr}"#,
                    num(p.x),
                    num(p.y),
                    num(p.width),
                    num(p.height),
                    num(p.radius)
                )
                .unwrap();
                if fill.is_empty() {
                    fill = "none".into();
                }
                write!(out, r#" fill="{}""#, escape_text(&fill)).unwrap();
                if !stroke.is_empty() && p.stroke_width > 0.0 {
                    write!(
                        out,
                        r#" stroke="{}" stroke-width="{}""#,
                        escape_text(&stroke),
                        num(p.stroke_width)
                    )
                    .unwrap();
                }
                out.push_str("/>");
            }
            PrimitiveKind::Line => {
                if stroke.is_empty() {
                    stroke = "currentColor".into();
                }
                write!(
                    out,
                    r#"<line x1="{}" y1="{}" x2="{}" y2="{}"{class_attr} stroke="{}" stroke-width="{}"/>"#,
                    num(p.x),
                    num(p.y),
                    num(p.x2),
                    num(p.y2),
                    escape_text(&stroke),
                    num(p.stroke_width)
                )
                .unwrap();
            }
            PrimitiveKind::Text => {
                if fill.is_empty() {
                    fill = "currentColor".into();
                }
                let mut write_text = |underline, clip: &str| {
                    write!(
                        out,
                        r#"<text x="{}" y="{}"{class_attr} fill="{}" font-size="{}" xml:space="preserve""#,
                        num(p.x),
                        num(p.y),
                        escape_text(&fill),
                        num(p.font_size)
                    )
                    .unwrap();
                    if !clip.is_empty() {
                        if underline {
                            out.push_str(r#" aria-hidden="true""#);
                        }
                        let selection = if underline { ";user-select:none" } else { "" };
                        write!(out, r#" style="clip-path:{clip}{selection}""#).unwrap();
                    }
                    let decoration = match (underline, p.line_through) {
                        (false, false) => "",
                        (true, false) => "underline",
                        (false, true) => "line-through",
                        (true, true) => "underline line-through",
                    };
                    if !decoration.is_empty() {
                        write!(out, r#" text-decoration="{decoration}""#).unwrap();
                    }
                    if p.synthetic_bold {
                        out.push_str(r#" font-weight="bold""#);
                    }
                    if p.synthetic_italic {
                        out.push_str(r#" font-style="italic""#);
                    }
                    if p.text_length {
                        write!(
                            out,
                            r#" textLength="{}" lengthAdjust="spacingAndGlyphs""#,
                            num(p.width)
                        )
                        .unwrap();
                    }
                    write!(out, ">{}</text>", escape_text(&p.text)).unwrap();
                };
                let progress = underline_progress.map(|progress| {
                    if progress > 0.0 && progress < 1.0 && p.width > 0.0 {
                        // A single pen advances across the label's styled runs.
                        let distance = go_fnmsub(progress, layout.width as f64, p.x);
                        (distance / p.width).clamp(0.0, 1.0)
                    } else {
                        progress
                    }
                });
                match progress {
                    None => write_text(underline, ""),
                    Some(0.0) => write_text(false, ""),
                    Some(1.0) => write_text(true, ""),
                    Some(progress) => {
                        let (decorated, plain) = underline::clips(progress);
                        write_text(true, &decorated);
                        write_text(false, &plain);
                    }
                }
            }
        }
        if linked {
            out.push_str("</a>");
        }
    }
    out.push_str("</g>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(label: &str, font_size: i64, width: i64, height: i64) -> (MarkdownLayout, String) {
        let theme = Theme::find(0);
        let mut renderer = MarkdownRenderer::new(None, None, Some(&theme));
        let layout = renderer
            .layout(label, "DEFAULT", font_size)
            .expect("layout");
        let svg = renderer.render(
            &layout,
            0.0,
            166.0,
            width,
            height,
            "N1",
            "transparent",
            false,
            false,
            None,
            &mut BTreeSet::new(),
        );
        assert_eq!(renderer.generated_corpus(), layout.corpus);
        (layout, svg)
    }

    // Number format follows v0.10.1 MarkdownLayout.SVG CompactNumbers
    // (lib/textmeasure/markdown_svg.go), which trims mdFloat when the default
    // stylesheet is active. Layout dimensions are the board label sizes.
    #[test]
    fn inline_code_matches_pinned_golden() {
        let (layout, svg) = render("`code`", 16, 46, 24);
        assert_eq!((layout.width, layout.height), (46, 24));
        assert_eq!(
            svg,
            r##"<svg x="0" y="166" width="46" height="24" viewBox="0 0 46 24" overflow="hidden"><g class="md md-native"><rect x="0" y="2.28" width="43.499" height="22.44" rx="6" class="fill-N6" fill="#EEF1F8"/><text x="5.44" y="18" class="md-text text-mono fill-N1" fill="#0A0F25" font-size="13.6" xml:space="preserve">code</text></g></svg>"##
        );
    }

    #[test]
    fn fenced_code_block_matches_pinned_golden() {
        let (layout, svg) = render(
            "```\n{\n\tfenced: \"block\",\n\tof: \"json\",\n}\n```",
            16,
            196,
            111,
        );
        assert_eq!((layout.width, layout.height), (196, 111));
        assert_eq!(
            svg,
            r##"<svg x="0" y="166" width="196" height="111" viewBox="0 0 196 111" overflow="hidden"><g class="md md-native"><rect x="0" y="0" width="196" height="110.88" rx="6" class="fill-N6" fill="#EEF1F8"/><text x="16" y="30.36" class="md-text text-mono fill-N1" fill="#0A0F25" font-size="13.6" xml:space="preserve">{</text><text x="16" y="50.08" class="md-text text-mono fill-N1" fill="#0A0F25" font-size="13.6" xml:space="preserve">    fenced: &#34;block&#34;,</text><text x="16" y="69.8" class="md-text text-mono fill-N1" fill="#0A0F25" font-size="13.6" xml:space="preserve">    of: &#34;json&#34;,</text><text x="16" y="89.52" class="md-text text-mono fill-N1" fill="#0A0F25" font-size="13.6" xml:space="preserve">}</text></g></svg>"##
        );
    }

    #[test]
    fn nested_list_links_match_pinned_golden() {
        let label = "\n- [Overview](#overview) ok _this is all measured_\n\t- [Philosophy](#philosophy)\n\t- [Inline HTML](#html)\n";
        let (layout, svg) = render(label, 16, 245, 76);
        assert_eq!((layout.width, layout.height), (245, 76));
        assert_eq!(
            svg,
            r##"<svg x="0" y="166" width="245" height="76" viewBox="0 0 245 76" overflow="hidden"><g class="md md-native"><rect x="15" y="11" width="5" height="5" rx="2.5" class="fill-N1" fill="#0A0F25"/><a href="#overview" xlink:href="#overview"><text x="32" y="18" class="md-text text fill-B2" fill="#0D32B2" font-size="16" xml:space="preserve">Overview</text></a><text x="94.406" y="18" class="md-text text fill-N1" fill="#0A0F25" font-size="16" xml:space="preserve"> ok </text><text x="117.406" y="18" class="md-text text-italic fill-N1" fill="#0A0F25" font-size="16" xml:space="preserve">this is all measured</text><rect x="47" y="35" width="5" height="5" rx="2.5" class="stroke-N1" fill="none" stroke="#0A0F25" stroke-width="1"/><a href="#philosophy" xlink:href="#philosophy"><text x="64" y="42" class="md-text text fill-B2" fill="#0D32B2" font-size="16" xml:space="preserve">Philosophy</text></a><rect x="47" y="63" width="5" height="5" rx="2.5" class="stroke-N1" fill="none" stroke="#0A0F25" stroke-width="1"/><a href="#html" xlink:href="#html"><text x="64" y="70" class="md-text text fill-B2" fill="#0D32B2" font-size="16" xml:space="preserve">Inline HTML</text></a></g></svg>"##
        );
    }

    #[test]
    fn unsupported_html_element_is_an_error_like_go() {
        let theme = Theme::find(0);
        let mut renderer = MarkdownRenderer::new(None, None, Some(&theme));
        let error = renderer.layout("<div>x</div>", "", 16).unwrap_err();
        assert_eq!(
            error,
            "native Markdown SVG does not support HTML element <div>"
        );
    }

    #[test]
    fn dangerous_links_are_not_emitted() {
        assert_eq!(safe_markdown_link(" java\tscript:alert(1)"), "");
        assert_eq!(
            safe_markdown_link("data:image/png;base64,AA"),
            "data:image/png;base64,AA"
        );
        assert_eq!(safe_markdown_link("DATA:text/html,x"), "");
        assert_eq!(
            safe_markdown_link(" https://d2lang.com "),
            "https://d2lang.com"
        );
        assert_eq!(safe_markdown_link("j&#x61;vascript:alert(1)"), "");
        assert_eq!(safe_markdown_link("java%0Ascript:alert(1)"), "");
        assert_eq!(safe_markdown_link("java%250Ascript:alert(1)"), "");
        for label in [
            "[click](j&#x61;vascript:alert(1))",
            "[click](java%0Ascript:alert(1))",
            "[click](java%250Ascript:alert(1))",
        ] {
            let (_, svg) = render(label, 16, 80, 24);
            assert!(!svg.contains("<a "), "{label}");
            assert!(svg.contains(">click<"), "{label}");
        }
    }

    #[test]
    fn html_tree_follows_x_net_html_for_goldmark_output() {
        let (dom, body) =
            dom::parse_document("<p>a &amp; b &copy</p>\n<ul>\n<li>x<li>y</ul>\n<pre>\nz</pre>");
        let kids: Vec<_> = dom
            .children(body)
            .map(|id| dom.node(id).data.clone())
            .collect();
        assert_eq!(kids, ["p", "\n", "ul", "\n", "pre"]);
        let p = dom.node(body).first_child.unwrap();
        assert_eq!(
            dom.node(dom.node(p).first_child.unwrap()).data,
            "a & b \u{a9}"
        );
        let ul = dom.children(body).nth(2).unwrap();
        assert_eq!(
            dom.children(ul)
                .filter(|&li| dom.is_element(li, "li"))
                .count(),
            2
        );
        let pre = dom.node(body).last_child.unwrap();
        assert_eq!(dom.markdown_node_text(pre), "z");
    }
}
