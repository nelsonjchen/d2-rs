// SPDX-License-Identifier: MPL-2.0
//! d2svg/shape_image.go, including viewer-side fitting for unresolved sources.
use std::borrow::Cow;
use std::io::{self, Read};

use base64::read::DecoderReader;

use super::element::ThemableElement;
use super::markup::{self as svg, attr};
use super::svgtext::format_float;
use crate::target::TargetShape;

pub type ImageSize<'a> = dyn Fn(&str) -> Option<(f64, f64)> + 'a;

pub(crate) fn append_fitted_image(
    writer: &mut String,
    mut image: ThemableElement<'_>,
    shape: &TargetShape,
    clip: &str,
    image_size: Option<&ImageSize<'_>>,
) -> Result<(), String> {
    let fit = shape.image_fit.as_deref().unwrap_or_default();
    let position = shape.image_position.as_deref().unwrap_or_default();
    let alignment = match position {
        "top-left" => (0, 0),
        "top-center" => (1, 0),
        "top-right" => (2, 0),
        "center-left" => (0, 1),
        "" | "center" | "center-center" => (1, 1),
        "center-right" => (2, 1),
        "bottom-left" => (0, 2),
        "bottom-center" => (1, 2),
        "bottom-right" => (2, 2),
        _ => (0, 0),
    };
    let mut frame = vec![
        attr("x", shape.pos.x.to_string()),
        attr("y", shape.pos.y.to_string()),
        attr("width", shape.width.to_string()),
        attr("height", shape.height.to_string()),
    ];
    let clipped = shape.icon_border_radius != 0;
    let clip_attr = || attr("clip-path", svg::local_iri(&svg::literal_id(clip)));
    let size = image_size
        .and_then(|lookup| lookup(&image.href))
        .or_else(|| data_image_size(&image.href));
    if let Some((width, height)) = size.filter(|(width, height)| {
        *width > 0.0 && *height > 0.0 && width.is_finite() && height.is_finite()
    }) {
        // d2image.Aspect and d2scene.AspectRatioMatrix with both origins at zero.
        let (x, y) = alignment;
        let align = 1 + y * 3 + x;
        let aspect = match fit {
            "fill" => [0, 0],
            "cover" => [align, 1],
            "none" => [align, 2],
            "scale-down" => [align, 3],
            _ => [align, 0],
        };
        let [a, _, _, d, e, f] = d2_rs_math::svg_viewport::aspect_matrix(
            [0.0, 0.0, width, height],
            [0.0, 0.0, image.width, image.height],
            aspect,
        )
        .map_err(|error| {
            format!(
                "image {}: {error}",
                d2_rs_core::quote_go_bytes(shape.id.as_bytes())
            )
        })?;
        if clipped {
            writer.push_str(&svg::open_element("g", &[clip_attr()]));
        }
        frame.push(attr("overflow", "hidden"));
        writer.push_str(&svg::open_element("svg", &frame));
        image.x = 0.0;
        image.y = 0.0;
        image.width = width;
        image.height = height;
        let [a, d, e, f] = [a, d, e, f].map(format_float);
        image.transform = format!("matrix({a} 0 0 {d} {e} {f})");
        writer.push_str(&image.render());
        writer.push_str("</svg>");
        if clipped {
            writer.push_str("</g>");
        }
    } else if fit == "fill" {
        image.add_attributes([attr("preserveAspectRatio", "none")]);
        if clipped {
            image.set_clip_path_id(&svg::literal_id(clip));
        }
        writer.push_str(&image.render());
    } else {
        if clipped {
            frame.push(clip_attr());
        }
        let fit = if fit.is_empty() { "contain" } else { fit };
        let (x, y) = (alignment.0 * 50, alignment.1 * 50);
        let style = format!(
            "display:block;width:100%;height:100%;object-fit:{fit};object-position:{x}% {y}%"
        );
        writer.push_str(&svg::open_element("foreignObject", &frame));
        let mut img = svg::open_element(
            "img",
            &[
                attr(svg::FITTED_IMAGE_ATTRIBUTE, ""),
                attr("src", &image.href),
                attr("xmlns", "http://www.w3.org/1999/xhtml"),
                attr("alt", ""),
                attr("style", style),
            ],
        );
        img.pop();
        writer.push_str(&img);
        writer.push_str("/></foreignObject>");
    }
    Ok(())
}

fn data_image_size(source: &str) -> Option<(f64, f64)> {
    const MAX_BYTES: usize = 4 << 20;
    if !source.get(..5)?.eq_ignore_ascii_case("data:") {
        return None;
    }
    let body = &source[5..];
    let comma = body.as_bytes().iter().take(1024).position(|&c| c == b',')?;
    let meta = body[..comma].to_ascii_lowercase();
    let media_type = meta.split(';').next()?;
    let body = &body[comma + 1..];
    let base64 = meta.ends_with(";base64");
    let bytes = if base64
        && !body
            .as_bytes()
            .iter()
            .take(MAX_BYTES * 2)
            .any(|&c| c == b'%')
    {
        Cow::Borrowed(body.as_bytes())
    } else {
        if body.len() > MAX_BYTES {
            return None;
        }
        Cow::Owned(super::svgposter::path_unescape(body)?)
    };
    let mut decoded = Vec::new();
    let limit = if media_type == "image/svg+xml" {
        64 << 10
    } else if cfg!(target_arch = "wasm32") {
        match media_type {
            "image/png" => 24,
            "image/gif" => 10,
            _ => return None,
        }
    } else {
        MAX_BYTES + 1
    };
    if base64 {
        // The Go decoder ignores only CR and LF, and accepts nonzero padding bits.
        let bytes = if bytes.contains(&b'\r') || bytes.contains(&b'\n') {
            Cow::Owned(
                bytes
                    .iter()
                    .copied()
                    .filter(|c| !matches!(c, b'\r' | b'\n'))
                    .collect(),
            )
        } else {
            bytes
        };
        const ENGINE: base64::engine::GeneralPurpose = base64::engine::GeneralPurpose::new(
            &base64::alphabet::STANDARD,
            base64::engine::general_purpose::PAD.with_decode_allow_trailing_bits(true),
        );
        let read = DecoderReader::new(bytes.as_ref(), &ENGINE)
            .take(limit as u64)
            .read_to_end(&mut decoded);
        if read.is_err() && media_type != "image/svg+xml" {
            return None;
        }
    } else {
        io::Read::take(bytes.as_ref(), limit as u64)
            .read_to_end(&mut decoded)
            .ok()?;
    }
    if media_type == "image/svg+xml" {
        return svg::intrinsic_size(&decoded);
    }
    if decoded.len() > MAX_BYTES {
        return None;
    }
    data_raster_size(media_type, &decoded)
}

#[cfg(not(target_arch = "wasm32"))]
fn data_raster_size(media_type: &str, data: &[u8]) -> Option<(f64, f64)> {
    let size =
        d2_rs_math::svg_image_config::raster_config(data, media_type.strip_prefix("image/")?, None)
            .ok()?;
    Some((size.width as f64, size.height as f64))
}

#[cfg(target_arch = "wasm32")]
fn data_raster_size(media_type: &str, data: &[u8]) -> Option<(f64, f64)> {
    let (width, height) = match media_type {
        "image/png" if data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR") => (
            u32::from_be_bytes(data.get(16..20)?.try_into().ok()?),
            u32::from_be_bytes(data.get(20..24)?.try_into().ok()?),
        ),
        "image/gif" if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") => (
            u16::from_le_bytes(data.get(6..8)?.try_into().ok()?).into(),
            u16::from_le_bytes(data.get(8..10)?.try_into().ok()?).into(),
        ),
        _ => return None,
    };
    (width > 0 && height > 0 && width <= i32::MAX as u32 && height <= i32::MAX as u32)
        .then_some((f64::from(width), f64::from(height)))
}
