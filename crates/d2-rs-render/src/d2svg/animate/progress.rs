// SPDX-License-Identifier: MPL-2.0
// Port of D2 d2renderers/d2animate/{progress,progress_ticks}.go.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use d2_rs_math::svg_color::parse_rgba;

use super::super::color::is_theme_color;
use super::super::element::{Theme, resolve_theme_color};
use super::super::markup::{attr, render_attributes};
use super::{
    PlaybackFrame, RenderOpts, layer_links::Link, layer_navigation::LayerSlot, open_layer_frame,
    percentage,
};

pub(super) const GAP: i64 = 8;

pub(super) fn line_height(width: i64, height: i64) -> i64 {
    if width <= 0 || height <= 0 {
        return 0;
    }
    ((width.min(height) as f64 / 100.).round() as i64)
        .clamp(2, 6)
        .min(height)
}

pub(super) struct Footer<'a> {
    pub width: i64,
    pub top: i64,
    pub line_height: i64,
    pub total_ms: i64,
    pub hash: &'a str,
    pub frames: &'a [PlaybackFrame<'a>],
    pub durations: &'a [i64],
    pub opts: &'a RenderOpts,
    pub explicit: &'a str,
    pub links: &'a [Link],
    pub slots: &'a [LayerSlot],
    pub has_camera: bool,
    pub has_pullback: bool,
}

impl Footer<'_> {
    pub fn render(&self, css: &mut String) -> Result<(String, bool), String> {
        d2_rs_language::compiler::validate_animate_progress_color(self.explicit)?;
        let fill = &self.frames[0].diagram.root.fill;
        let uniform = self
            .frames
            .iter()
            .all(|frame| frame.diagram.root.fill == *fill);
        let mut light = Theme::find(self.opts.theme_id.unwrap_or(0));
        light.apply_overrides(self.opts.theme_overrides.as_ref());
        let dark = self.opts.dark_theme_id.map(|id| {
            let mut dark = Theme::find(id);
            dark.apply_overrides(self.opts.dark_theme_overrides.as_ref());
            dark
        });

        let filtered =
            !uniform && (self.has_camera || self.linked_ink_varies(&light, dark.as_ref()));
        let (light_ink, dark_ink) = if filtered {
            ("white".to_owned(), None)
        } else {
            (
                ink(&light, footer_fill(fill)),
                dark.as_ref().map(|theme| ink(theme, footer_fill(fill))),
            )
        };
        let ink_clock = if uniform || filtered {
            String::new()
        } else {
            self.ink_clock(css, &light, dark.as_ref())
        };
        let mut class = format!("d2-progress-{}", self.hash);
        let hash = self.hash;
        write!(css, "@keyframes d2Progress-{hash}{{from{{transform:scaleX(0)}}to{{transform:scaleX(1)}}}}.{class}{{transform-box:fill-box;transform-origin:left}}").unwrap();
        let paint = if let Some(dark) = dark_ink.filter(|dark| *dark != light_ink) {
            write!(css, ".{class}{{fill:var(--d2-progress-light)}}@media screen and (prefers-color-scheme:dark){{.{class}{{fill:var(--d2-progress-dark)}}}}").unwrap();
            format!("--d2-progress-light:{light_ink};--d2-progress-dark:{dark};")
        } else {
            format!("fill:{light_ink};")
        };
        if !self.links.is_empty() {
            write!(
                css,
                ".d2-layer-link-{hash}:target~g>.{class}{{animation-play-state:paused!important}}"
            )
            .unwrap();
        }
        write!(css, "@media(prefers-reduced-motion:reduce){{.{class}{{visibility:hidden;animation:none!important}}}}").unwrap();
        let total = self.total_ms;
        let mut track_paint = paint.clone();
        if !ink_clock.is_empty() {
            write!(
                track_paint,
                "animation:{ink_clock} {total}ms steps(1,end) infinite"
            )
            .unwrap();
            if !self.links.is_empty() {
                write!(class, " {ink_clock}").unwrap();
            }
        }
        let mut clock = format!("animation:d2Progress-{hash} {total}ms linear infinite");
        let played_paint = if !self.explicit.is_empty() {
            format!("fill:{};", self.explicit)
        } else {
            if !ink_clock.is_empty() {
                write!(clock, ",{ink_clock} {total}ms steps(1,end) infinite").unwrap();
            }
            paint
        };

        let linked_matte = !uniform && !self.links.is_empty();
        if !uniform && self.has_pullback {
            write!(css, ".d2-footer-{hash} .d2-frame-{hash},.d2-footer-{hash} .d2-frame-{hash}>g>g,.d2-footer-{hash} [class^=d2-matte-]{{filter:none!important}}").unwrap();
        }
        if linked_matte {
            write!(
                css,
                ".d2-footer-{hash} g{{transform:none!important;pointer-events:none!important}}"
            )
            .unwrap();
        }
        let mut body = String::new();
        for (i, frame) in self.frames.iter().enumerate() {
            if let Some(fill) = footer_fill(&frame.diagram.root.fill) {
                let mut attributes = vec![
                    attr("x", "0"),
                    attr("y", self.top.to_string()),
                    attr("width", self.width.to_string()),
                    attr("height", (GAP + self.line_height).to_string()),
                ];
                let palette = is_theme_color(fill);
                if !palette || dark.is_none() {
                    attributes.push(attr("fill", resolve_theme_color(&light, fill)));
                }
                let mut class = String::new();
                if !uniform && !linked_matte {
                    write!(class, "d2-matte-{i}").unwrap();
                }
                if palette {
                    write!(class, " fill-{fill}").unwrap();
                }
                if !class.is_empty() {
                    attributes.push(attr("class", class));
                }
                if linked_matte {
                    open_layer_frame(&mut body, hash, i, total, self.slots, false, true);
                } else if !uniform {
                    let style = format!(
                        "transform:none!important;animation:d2Transition-{hash}-{i} {total}ms steps(1,end) infinite"
                    );
                    attributes.push(attr("style", style));
                }
                write!(body, "<rect{}/>", render_attributes(&attributes)).unwrap();
                if linked_matte {
                    body.push_str("</g></g></g>");
                }
            }
            if uniform {
                break;
            }
        }
        let mut footer = String::new();
        if !body.is_empty() || filtered {
            write!(footer, r#"<g class="{hash} d2-footer-{hash}" aria-hidden="true" pointer-events="none">{body}</g>"#).unwrap();
        }
        let (segments, clip) = self.segments();
        footer.push_str(&segments);
        let y = self.top + GAP;
        let width = self.width;
        let height = self.line_height;
        let mut track = format!(
            r#"<path class="{class}" d="M0 {y}h{width}v{height}H0z" opacity="0.24" aria-hidden="true" pointer-events="none" style="{track_paint}"/>"#
        );
        if !self.explicit.is_empty() {
            class = format!("d2-progress-{hash}");
        }
        let played = format!(
            r#"<rect class="{class}" x="0" y="{y}" width="{width}" height="{height}" transform="scale(0 1)" pointer-events="none" aria-hidden="true" style="{played_paint}{clock}"/>"#
        );
        if filtered {
            let canvas = hex_rgb(canvas(&light));
            let night = dark
                .as_ref()
                .map_or_else(|| canvas.clone(), |theme| hex_rgb(self::canvas(theme)));
            let top = self.top;
            let band = GAP + height;
            let sample_y = top - GAP;
            let id = format!(
                "d2-ink-{hash}-{width}-{top}-{band}-{}{}",
                &canvas[1..],
                &night[1..]
            );
            if night != canvas {
                write!(css, "@media screen and (prefers-color-scheme:dark){{#{id}>feFlood{{flood-color:{night}}}}}").unwrap();
            }
            write!(css, ".{id} rect:not([aria-hidden]){{y:{sample_y}px;height:{GAP}px}}@media(prefers-reduced-motion:reduce){{.{id}{{display:none}}}}").unwrap();
            write_filter(&mut footer, &id, &canvas, [width, sample_y, y, height]);
            if self.explicit.is_empty() {
                track.push_str(&played);
            }
            write!(footer, r#"<g class="{hash} d2-footer-{hash} {id}" aria-hidden="true" pointer-events="none" filter="url(#{id})"{clip}>{body}{track}</g>"#).unwrap();
            if !self.explicit.is_empty() {
                write!(footer, "<g{clip}>{played}</g>").unwrap();
            }
        } else {
            write!(footer, "<g{clip}>{track}{played}</g>").unwrap();
        }
        Ok((footer, linked_matte))
    }

    fn linked_ink_varies(&self, light: &Theme, dark: Option<&Theme>) -> bool {
        let active: HashSet<_> = self
            .links
            .iter()
            .filter_map(|link| link.sequence(self.slots))
            .map(|slot| slot.id)
            .collect();
        if active.is_empty() {
            return false;
        }
        let varies = |theme: &Theme| {
            let mut colors = HashMap::new();
            for (slot, frame) in self.slots.iter().zip(self.frames) {
                if active.contains(&slot.id) {
                    let color = ink(theme, footer_fill(&frame.diagram.root.fill));
                    if let Some(previous) = colors.insert(slot.id, color.clone())
                        && previous != color
                    {
                        return true;
                    }
                }
            }
            false
        };
        varies(light) || dark.is_some_and(varies)
    }

    fn ink_clock(&self, css: &mut String, light: &Theme, dark: Option<&Theme>) -> String {
        let track = |theme: &Theme| {
            let mut stops = String::new();
            let mut previous = String::new();
            let mut last_fill = None;
            let mut elapsed = 0;
            for frame in self.frames {
                let at = elapsed;
                elapsed += frame.duration_ms;
                let fill = &frame.diagram.root.fill;
                if last_fill.replace(fill) == Some(fill) {
                    continue;
                }
                let ink = ink(theme, footer_fill(fill));
                if ink != previous {
                    let time = percentage(at, self.total_ms, frame.uniform_start_ms);
                    write!(stops, "{time}{{fill:{ink}}}").unwrap();
                    previous = ink;
                }
            }
            stops
        };
        let day = track(light);
        let night = dark.map_or_else(String::new, track);
        let name = format!("d2Ink-{:x}", fnv1a(day.bytes().chain(night.bytes())));
        write!(css, "@keyframes {name}{{{day}}}").unwrap();
        if !night.is_empty() && night != day {
            write!(
                css,
                "@media screen and (prefers-color-scheme:dark){{@keyframes {name}{{{night}}}}}"
            )
            .unwrap();
        }
        for link in self.links {
            let fill = footer_fill(&self.frames[link.to].diagram.root.fill);
            let light_ink = ink(light, fill);
            let selector = format!("#{}:target~g>.{name}", link.id);
            write!(css, "{selector}{{fill:{light_ink}!important}}").unwrap();
            if let Some(night) = dark
                .map(|theme| ink(theme, fill))
                .filter(|color| *color != light_ink)
            {
                write!(css, "@media screen and (prefers-color-scheme:dark){{{selector}{{fill:{night}!important}}}}").unwrap();
            }
        }
        name
    }

    fn segments(&self) -> (String, String) {
        let mut path = String::new();
        let mut elapsed = 0;
        let mut last = 0;
        let gap = self.line_height.min(4) + 2;
        let segment = |path: &mut String, start, end| {
            let wide = end - start;
            let top = self.top;
            let height = self.line_height + 2 * GAP;
            write!(path, "M{start} {top}h{wide}v{height}H{start}z").unwrap();
        };
        for (i, frame) in self.frames[..self.frames.len() - 1].iter().enumerate() {
            elapsed += self.durations[i];
            if frame.tween_sample || self.width < 2 || self.line_height == 0 {
                continue;
            }
            let center = ((elapsed as f64 / self.total_ms as f64 * self.width as f64).round()
                as i64)
                .clamp(1, self.width - 1);
            let left = center - gap / 2;
            if left - last >= gap && self.width - left >= 2 * gap {
                segment(&mut path, last, left);
                last = left + gap;
            }
        }
        if last == 0 {
            (String::new(), String::new())
        } else {
            segment(&mut path, last, self.width);
            let id = format!("d2-segments-{}-{:x}", self.hash, fnv1a(path.bytes()));
            (
                format!(r#"<defs><clipPath id="{id}"><path d="{path}"/></clipPath></defs>"#),
                format!(r#" clip-path="url(#{id})""#),
            )
        }
    }
}

fn write_filter(
    footer: &mut String,
    id: &str,
    canvas: &str,
    [width, sample_y, mask_y, height]: [i64; 4],
) {
    let filter_height = mask_y - sample_y + height;
    let shift = mask_y - sample_y - 1;
    // Match Go's linear-sRGB inverse contrast threshold and restrict the
    // sampled matte to the footer band and the animated progress masks.
    write!(footer, r#"<defs><filter id="{id}" filterUnits="userSpaceOnUse" color-interpolation-filters="sRGB" x="0" y="{sample_y}" width="{width}" height="{filter_height}"><feOffset in="SourceGraphic" dy="{shift}" result="matte"/><feFlood flood-color="{canvas}"/><feComposite in="matte" operator="over" result="bg"/><feComponentTransfer in="bg" result="inv"><feFuncR type="linear" slope="-1" intercept="1"/><feFuncG type="linear" slope="-1" intercept="1"/><feFuncB type="linear" slope="-1" intercept="1"/></feComponentTransfer><feColorMatrix in="bg" type="luminanceToAlpha" color-interpolation-filters="linearRGB" result="L"/><feColorMatrix in="inv" type="luminanceToAlpha" color-interpolation-filters="linearRGB" result="I"/><feComposite in="L" in2="I" operator="arithmetic" k2="255" k3="-790.5" k4="-26.775" result="a"/><feComposite in="I" in2="L" operator="arithmetic" k2="255" k3="-790.5" k4="-26.775"/><feComposite in2="a" operator="over"/><feComponentTransfer><feFuncA type="discrete" tableValues="0 1"/></feComponentTransfer><feComposite in="inv" operator="in" result="good"/><feComponentTransfer in="L"><feFuncA type="linear" slope="-1" intercept=".67913"/></feComponentTransfer><feComponentTransfer><feFuncA type="discrete" tableValues="0 1"/></feComponentTransfer><feColorMatrix values="0 0 0 1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 0 1"/><feComposite in="good" operator="over"/><feComposite in2="SourceAlpha" operator="in" y="{mask_y}" height="{height}"/></filter></defs>"#).unwrap();
}

fn fnv1a(bytes: impl Iterator<Item = u8>) -> u32 {
    bytes.fold(2_166_136_261, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
    })
}

fn footer_fill(fill: &str) -> Option<&str> {
    if fill.is_empty() || fill == "none" || fill.eq_ignore_ascii_case("transparent") {
        None
    } else if is_theme_color(fill) || parse_rgba(fill).is_some() {
        Some(fill)
    } else {
        Some("N7")
    }
}

fn canvas(theme: &Theme) -> [u8; 4] {
    parse_rgba(&theme.colors.n7)
        .filter(|rgba| rgba[3] == 255)
        .unwrap_or([255; 4])
}

fn hex_rgb([r, g, b, _]: [u8; 4]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn ink(theme: &Theme, fill: Option<&str>) -> String {
    let mut bg = canvas(theme);
    if let Some([r, g, b, a]) = fill.and_then(|fill| parse_rgba(resolve_theme_color(theme, fill))) {
        let a = u32::from(a);
        for (dest, src) in bg.iter_mut().zip([r, g, b]) {
            *dest = ((u32::from(src) * a + u32::from(*dest) * (255 - a) + 127) / 255) as u8;
        }
    }
    let inverse = [255 - bg[0], 255 - bg[1], 255 - bg[2], 255];
    let luminance = |rgb: [u8; 4]| {
        let linear = |channel: u8| {
            let value = f64::from(channel) / 255.;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2]) + 0.05
    };
    let background = luminance(bg);
    let color = luminance(inverse);
    if background.max(color) >= 3. * background.min(color) {
        hex_rgb(inverse)
    } else if background / 0.05 >= 1.05 / background {
        "#000000".to_owned()
    } else {
        "#ffffff".to_owned()
    }
}
