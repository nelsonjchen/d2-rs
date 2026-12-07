// SPDX-License-Identifier: MPL-2.0
//! CLI adapter for the bounded imgbundler algorithms and existing native
//! imageasset resolver/workers. This is one document-scoped budget.
use super::*;
use d2_rs_cli::imgbundler::{self, Budget, Options};

/// Resolve fitted-image metadata during SVG rendering, then reuse loaded
/// sources for the bundling pass. Plain images follow the existing batch path.
pub(super) fn render_and_bundle(
    source_args: &[String],
    include_remote: bool,
    render: impl FnOnce(&d2_rs_render::SvgImageSize<'_>) -> Result<Vec<u8>, String>,
) -> Result<(Vec<u8>, Vec<(String, String)>), String> {
    let source = std::cell::OnceCell::new();
    let assets = std::cell::RefCell::new(FittedAssets::default());
    let svg = render(&|href| {
        if href
            .as_bytes()
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"data:"))
            || !include_remote && imgbundler_remote_reference(href)
        {
            return None;
        }
        let mut assets = assets.borrow_mut();
        if let Some((size, _)) = assets.loaded.get(href) {
            return *size;
        }
        if assets.loaded.len() >= imgbundler::MAX_REFERENCES {
            return None;
        }
        let (base, policy) =
            source.get_or_init(|| (raster_asset::resolver_base(source_args), local_files()));
        let (size, asset) = match raster_asset::resolve_reference(href, base, policy) {
            Ok(raster_asset::Outcome::Data(asset)) => {
                let bytes = asset.bytes.len() as i64;
                if assets.encoded + bytes > imgbundler::MAX_BUNDLED_BYTES {
                    return None;
                }
                let (size, decoded) = image_size(&asset);
                if assets.decoded + decoded > imgbundler::MAX_BUNDLED_BYTES {
                    return None;
                }
                assets.encoded += bytes;
                assets.decoded += decoded;
                (size, Some(asset))
            }
            _ => (None, None),
        };
        assets.loaded.insert(href.to_owned(), (size, asset));
        size
    })?;
    let loaded = assets
        .into_inner()
        .loaded
        .into_iter()
        .filter_map(|(href, (_, asset))| Some((href, asset?)))
        .collect();
    Ok(bundle_with_assets(
        source_args,
        include_remote,
        &svg,
        loaded,
    ))
}

type ImageDimensions = Option<(f64, f64)>;

#[derive(Default)]
struct FittedAssets {
    loaded: BTreeMap<String, (ImageDimensions, Option<raster_asset::Resolved>)>,
    encoded: i64,
    decoded: i64,
}

fn image_size(asset: &raster_asset::Resolved) -> (ImageDimensions, i64) {
    if asset.mime == "image/svg+xml" {
        return (d2_rs_render::svg::intrinsic_size(&asset.bytes), 0);
    }
    let cancel = watch::active_cancellation_token();
    let result = d2_rs_math::svg_image_config::raster_config(
        &asset.bytes,
        asset.mime.trim_start_matches("image/"),
        cancel.as_ref(),
    );
    match result {
        Ok(size) => (
            Some((size.width as f64, size.height as f64)),
            size.decoded_bytes,
        ),
        Err(_) => (None, 0),
    }
}

pub(super) fn bundle(
    source_args: &[String],
    include_remote: bool,
    svg: &[u8],
) -> (Vec<u8>, Vec<(String, String)>) {
    bundle_with_assets(source_args, include_remote, svg, BTreeMap::new())
}

fn bundle_with_assets(
    source_args: &[String],
    include_remote: bool,
    svg: &[u8],
    assets: BTreeMap<String, raster_asset::Resolved>,
) -> (Vec<u8>, Vec<(String, String)>) {
    let context = || match watch::active_cancellation_token().and_then(|token| token.error()) {
        Some(error) => Err(error.to_string()),
        None => Ok(()),
    };
    let (matches, hrefs) = match imgbundler::find_image_elements(
        svg,
        Options {
            local: true,
            remote: include_remote,
        },
        &context,
    ) {
        Ok(result) => result,
        Err(error) => return (svg.to_vec(), vec![(String::new(), error)]),
    };
    let base = raster_asset::resolver_base(source_args);
    let policy = local_files();
    let assets = (!assets.is_empty()).then(|| Mutex::new(assets));
    let budget = Mutex::new(Budget::new(imgbundler::MAX_BUNDLED_BYTES));
    let load = |raw: &str| {
        // imgbundler.resolveReplacement: html.UnescapeString, then ResolveReference.
        let href = imgbundler::decode_href(raw);
        let loaded = assets
            .as_ref()
            .and_then(|assets| assets.lock().unwrap().remove(&href));
        let outcome = match loaded {
            Some(asset) => raster_asset::Outcome::Data(asset),
            None => raster_asset::resolve_reference(&href, &base, &policy)?,
        };
        match outcome {
            raster_asset::Outcome::Data(resolved) => {
                let uri = compact_data_uri(resolved.mime, &resolved.bytes);
                imgbundler::replacement(&uri, &mut budget.lock().unwrap())?;
                Ok(Some(AssetData {
                    bytes: resolved.bytes,
                    content_type: Some(resolved.mime.to_owned()),
                }))
            }
            raster_asset::Outcome::Unavailable(error) => Err(error),
        }
    };
    let mut loaded = collect_asset_results_concurrent(hrefs, load);
    let replacements = loaded
        .assets
        .iter()
        .map(|(href, bytes)| {
            let uri = compact_data_uri(&loaded.content_types[href], bytes);
            (href.clone(), format!("<image href=\"{uri}\"").into_bytes())
        })
        .collect();
    match imgbundler::apply_replacements(
        svg,
        &matches,
        &replacements,
        imgbundler::MAX_OUTPUT_BYTES,
        &context,
    ) {
        Ok(output) => (output, loaded.failures),
        Err(error) => {
            // errors.Join(replacementErr, cause), preserving completed source
            // bytes when output-size/context admission fails.
            if let Some((_, cause)) = loaded.failures.first() {
                loaded.failures = vec![(String::new(), format!("{error}\n{cause}"))];
            } else {
                loaded.failures.push((String::new(), error));
            }
            (svg.to_vec(), loaded.failures)
        }
    }
}

/// imageasset.go CompactDataURIContext (imgbundler.go:376): SVG XML is
/// percent-encoded when that is shorter than base64; other images and longer
/// encodings keep the base64 data URI.
fn compact_data_uri(mime: &str, bytes: &[u8]) -> String {
    let base64_bytes = 5 + mime.len() + 8 + bytes.len().div_ceil(3) * 4;
    if mime == "image/svg+xml" {
        const PREFIX: &str = "data:image/svg+xml,";
        // imageURIByte: characters safe to copy literally into an XML attribute.
        let literal = |c: u8| c.is_ascii_alphanumeric() || b"-._~!$()*+,;=:@/".contains(&c);
        let mut size = PREFIX.len() + bytes.len();
        let mut shorter = true;
        for &c in bytes {
            if !literal(c) {
                if size + 2 >= base64_bytes {
                    shorter = false;
                    break;
                }
                size += 2;
            }
        }
        if shorter {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            let mut uri = String::with_capacity(size);
            uri.push_str(PREFIX);
            for &c in bytes {
                if literal(c) {
                    uri.push(c as char);
                } else {
                    uri.push('%');
                    uri.push(HEX[usize::from(c >> 4)] as char);
                    uri.push(HEX[usize::from(c & 15)] as char);
                }
            }
            return uri;
        }
    }
    let mut uri = String::with_capacity(base64_bytes);
    uri.push_str("data:");
    uri.push_str(mime);
    uri.push_str(";base64,");
    base64::engine::general_purpose::STANDARD.encode_string(bytes, &mut uri);
    uri
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scanner_failure_precedes_acquisition_and_keeps_original_svg() {
        let source = format!("<svg>{}</svg>", "<image href=\"absent.svg\"/>".repeat(4097));
        let (out, errors) = bundle(&[], true, source.as_bytes());
        assert_eq!(out, source.as_bytes());
        assert_eq!(
            errors,
            vec![(
                String::new(),
                "image references exceed maximum of 4096".into()
            )]
        );
    }
    #[test]
    fn compact_svg_data_uri_matches_imageasset_threshold() {
        // lib/imageasset/imageasset_test.go: literal URI bytes win, XML
        // syntax costs two bytes each, and base64 wins once it is shorter.
        assert_eq!(
            compact_data_uri("image/svg+xml", b"M0,0L1,1"),
            "data:image/svg+xml,M0,0L1,1"
        );
        assert_eq!(
            compact_data_uri("image/svg+xml", b"<a b=\"c\"/>"),
            "data:image/svg+xml,%3Ca%20b=%22c%22/%3E"
        );
        assert!(
            compact_data_uri("image/svg+xml", "\u{65e5}\u{672c}".as_bytes())
                .starts_with("data:image/svg+xml;base64,")
        );
        assert_eq!(
            compact_data_uri("image/png", b"M0"),
            "data:image/png;base64,TTA="
        );
    }

    #[test]
    fn fitted_browser_images_keep_their_element_when_bundled() {
        let artwork = "data:image/svg+xml,%3Csvg%2F%3E";
        let source = br#"<img data-d2-image-fit="" src="a.svg" alt=""/>"#;
        let (matches, _) = imgbundler::find_image_elements(
            source,
            Options {
                local: true,
                remote: false,
            },
            &|| Ok(()),
        )
        .unwrap();
        let replacement = imgbundler::replacement(artwork, &mut Budget::new(1024)).unwrap();
        let out = imgbundler::apply_replacements(
            source,
            &matches,
            &BTreeMap::from([("a.svg".into(), replacement)]),
            1024,
            &|| Ok(()),
        )
        .unwrap();
        assert_eq!(
            out,
            format!(r#"<img data-d2-image-fit="" src="{artwork}" alt=""/>"#).as_bytes()
        );
    }
    #[test]
    fn document_budget_adapter_preserves_duplicate_local_references() {
        let root = std::env::temp_dir().join(format!("d2-imgbundler-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let data = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
        std::fs::write(root.join("a&b.svg"), data).unwrap();
        let source = b"<svg><image href=\"a&amp;b.svg\"/><image href=\"a&#38;b.svg\"/></svg>";
        let (out, errors) = bundle(
            &[format!("--path={}", root.join("input.d2").display())],
            false,
            source,
        );
        assert!(errors.is_empty(), "{errors:?}");
        let uri = compact_data_uri("image/svg+xml", data);
        assert_eq!(
            out,
            format!("<svg><image href=\"{uri}\"/><image href=\"{uri}\"/></svg>").as_bytes()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reference_hrefs_unescape_local_paths_before_open() {
        let root = std::env::temp_dir().join(format!("d2-imgbundler-ref-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let data = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
        std::fs::write(root.join("my icon.svg"), data).unwrap();
        let source = b"<svg><image href=\"./my%20icon.svg\"/></svg>";
        let (out, errors) = bundle(
            &[format!("--path={}", root.join("input.d2").display())],
            false,
            source,
        );
        assert!(errors.is_empty(), "{errors:?}");
        let uri = compact_data_uri("image/svg+xml", data);
        assert_eq!(
            out,
            format!("<svg><image href=\"{uri}\"/></svg>").as_bytes()
        );
        let (out, errors) = bundle(
            &[format!("--path={}", root.join("input.d2").display())],
            false,
            b"<svg><image href=\"%2f%2fexample.com/photo.png\"/></svg>",
        );
        assert_eq!(
            out,
            b"<svg><image href=\"%2f%2fexample.com/photo.png\"/></svg>"
        );
        assert_eq!(
            errors,
            vec![(
                "%2f%2fexample.com/photo.png".into(),
                "imageasset: classify source \"%2f%2fexample.com/photo.png\": encoded network-path references are unsupported".into()
            )]
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// raster.go bundleRasterPreview: embed the native scene's immutable snapshot.
/// The scan is svg.ImageReferencePattern: `<image href="..."` and fitted
/// `<img data-d2-image-fit="" src="...">`. An empty capture is not a reference.
/// A prefix with no closing quote ends the scan; a later quote cannot exist.
/// Missing resources use the same SVG as the PNG, without retrying acquisition.
pub(super) fn raster_preview(
    svg: &[u8],
    options: &d2_rs_render::RenderOptions,
) -> Result<Vec<u8>, String> {
    const MAX_OUTPUT: usize = 192 << 20;
    raster_preview_with_limit(svg, MAX_OUTPUT, |source| {
        if options.unavailable_images.contains(source) {
            return Ok((
                "image/svg+xml",
                d2_rs_scenebuild::UNAVAILABLE_IMAGE_SVG.as_bytes(),
            ));
        }
        let bytes = options.asset_data.get(source).ok_or_else(|| {
            format!("preview image {source:?} was not resolved by the native scene")
        })?;
        Ok((raster_asset::resource_mime(bytes), bytes.as_slice()))
    })?
    .ok_or_else(|| format!("expanded output bytes exceed limit {MAX_OUTPUT}"))
}

pub(super) fn raster_preview_with_limit<'a>(
    svg: &[u8],
    max_output: usize,
    image: impl Fn(&str) -> Result<(&'a str, &'a [u8]), String>,
) -> Result<Option<Vec<u8>>, String> {
    const MAX_SOURCE: usize = 32 << 20;
    let context = || match watch::active_cancellation_token().and_then(|token| token.error()) {
        Some(error) => Err(error.to_string()),
        None => Ok(()),
    };
    context()?;
    if svg.len() > MAX_SOURCE {
        return Err(format!(
            "source bytes {} exceed limit {MAX_SOURCE}",
            svg.len()
        ));
    }
    if svg.len() > max_output {
        return Ok(None);
    }
    let mut references = Vec::new();
    let mut resources = BTreeMap::<String, (&str, &[u8], usize)>::new();
    let mut offset = 0;
    let mut count = 0;
    let mut output_bytes = svg.len();
    while let Some(image_match) = imgbundler::next_image_reference(svg, offset) {
        context()?;
        let start = image_match.href_start;
        let end = image_match.href_end;
        offset = image_match.end;
        count += 1;
        if count > 4096 {
            return Err(format!("image references {count} exceed limit 4096"));
        }
        let raw = String::from_utf8_lossy(&svg[start..end]);
        if raw
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
        {
            continue;
        }
        let source = imgbundler::decode_href(&raw);
        if !resources.contains_key(&source) {
            let (mime, bytes) = load_preview_snapshot(&source, &image)?;
            let uri_bytes = 5 + mime.len() + 8 + bytes.len().div_ceil(3) * 4;
            if uri_bytes > max_output {
                return Ok(None);
            }
            resources.insert(source.clone(), (mime, bytes, uri_bytes));
        }
        let length = end - start;
        let Some(expanded) = output_bytes
            .checked_sub(length)
            .and_then(|n| n.checked_add(resources[&source].2))
            .filter(|n| *n <= max_output)
        else {
            return Ok(None);
        };
        output_bytes = expanded;
        references.push((start, end, source));
    }
    let mut encoded = BTreeMap::new();
    for (source, (mime, bytes, uri_bytes)) in resources {
        let mut uri = String::with_capacity(uri_bytes);
        uri.push_str(&format!("data:{mime};base64,"));
        for chunk in bytes.chunks(48 << 10) {
            context()?;
            base64::engine::general_purpose::STANDARD.encode_string(chunk, &mut uri);
        }
        encoded.insert(source, uri);
    }
    let mut result = Vec::with_capacity(output_bytes);
    let mut copied = 0;
    for (start, end, source) in references {
        context()?;
        result.extend_from_slice(&svg[copied..start]);
        result.extend_from_slice(encoded[&source].as_bytes());
        copied = end;
    }
    result.extend_from_slice(&svg[copied..]);
    context()?;
    Ok(Some(result))
}

/// mcp_render.go mcpViewerPreview without a PNG resolver: a fresh
/// svgBundleResolver resolves each non-data reference in document order and
/// bundleRasterPreviewWithLimit embeds it as a base64 data URI. The first
/// resolution failure is the preview's error.
pub(super) fn resolved_preview_with_limit(
    source_args: &[String],
    svg: &[u8],
    max_output: usize,
) -> Result<Option<Vec<u8>>, String> {
    let base = raster_asset::resolver_base(source_args);
    let policy = local_files();
    let mut resolved = BTreeMap::<String, raster_asset::Resolved>::new();
    let mut offset = 0;
    while let Some(image_match) = imgbundler::next_image_reference(svg, offset) {
        offset = image_match.end;
        let raw = String::from_utf8_lossy(&svg[image_match.href_start..image_match.href_end]);
        if raw
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
        {
            continue;
        }
        let source = imgbundler::decode_href(&raw);
        if resolved.contains_key(&source) {
            continue;
        }
        match raster_asset::resolve_reference(&source, &base, &policy)? {
            raster_asset::Outcome::Data(asset) => {
                resolved.insert(source, asset);
            }
            raster_asset::Outcome::Unavailable(error) => return Err(error),
        }
    }
    raster_preview_with_limit(svg, max_output, |source| {
        resolved
            .get(source)
            .map(|asset| (asset.mime, asset.bytes.as_slice()))
            .ok_or_else(|| format!("preview image {source:?} was not resolved"))
    })
}

/// HTML-unescaped href, then the scene snapshot. The snapshot is keyed by
/// `icon.String()`; a local reference that does not hit is tried again after
/// `PathUnescape`. HTTP and data URIs are not unescaped.
fn load_preview_snapshot<'a>(
    source: &str,
    image: &impl Fn(&str) -> Result<(&'a str, &'a [u8]), String>,
) -> Result<(&'a str, &'a [u8]), String> {
    match image(source) {
        Ok(found) => Ok(found),
        Err(missing) => match raster_asset::preview_local_reference(source) {
            raster_asset::PreviewLocal::Literal => Err(missing),
            raster_asset::PreviewLocal::Decoded(path) => match image(&path) {
                Ok(found) => Ok(found),
                Err(_) => Err(missing),
            },
            raster_asset::PreviewLocal::EncodedNetwork(error) => Err(error),
        },
    }
}

#[cfg(test)]
mod raster_preview_tests {
    use super::*;
    #[test]
    fn snapshot_and_placeholder_unescape_without_reopening_sources() {
        let mut options = d2_rs_render::RenderOptions::default();
        let original = b"<svg width=\"1\" height=\"1\"/>".to_vec();
        options
            .asset_data
            .insert("asset&one.svg".into(), original.clone());
        options
            .unavailable_images
            .insert("missing&image.png".into());
        let source =
            br#"<svg><image href="asset&amp;one.svg"/><image href="missing&amp;image.png"/></svg>"#;
        let output = String::from_utf8(raster_preview(source, &options).unwrap()).unwrap();
        for bytes in [
            original.as_slice(),
            d2_rs_scenebuild::UNAVAILABLE_IMAGE_SVG.as_bytes(),
        ] {
            assert!(output.contains(&format!(
                "data:image/svg+xml;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )));
        }
        assert!(!output.contains("&amp;"));
    }
    #[test]
    fn counts_embedded_references_and_bounds_expansion() {
        let mut options = d2_rs_render::RenderOptions::default();
        let too_many = r#"<image href="data:image/png;base64,AA=="/>"#.repeat(4097);
        assert!(
            raster_preview(too_many.as_bytes(), &options)
                .unwrap_err()
                .contains("image references")
        );
        options
            .asset_data
            .insert("asset.svg".into(), vec![b' '; 65536]);
        let expanding = r#"<image href="asset.svg"/>"#.repeat(3000);
        assert!(
            raster_preview(expanding.as_bytes(), &options)
                .unwrap_err()
                .contains("expanded output bytes")
        );
    }
    #[test]
    fn fitted_images_and_unescaped_local_paths_use_the_snapshot() {
        let mut options = d2_rs_render::RenderOptions::default();
        let png = b"png-bytes".to_vec();
        options.asset_data.insert("fit.png".into(), png.clone());
        options
            .asset_data
            .insert("./my icon.svg".into(), png.clone());
        options
            .asset_data
            .insert("https://example.com/a%20b.png".into(), png.clone());
        let source = concat!(
            r#"<svg><img data-d2-image-fit="" src="fit.png"/>"#,
            r#"<image href="./my%20icon.svg"/>"#,
            r#"<image href="https://example.com/a%20b.png"/>"#,
            r#"<img src="fit.png"/>"#,
            r#"<image href="unterminated"#
        );
        let output =
            String::from_utf8(raster_preview(source.as_bytes(), &options).unwrap()).unwrap();
        let embedded = format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png)
        );
        assert_eq!(output.matches(&embedded).count(), 3);
        assert!(output.contains(r#"<img src="fit.png"/>"#));
        assert!(!output.contains(r#"data-d2-image-fit="" src="fit.png""#));
        assert!(output.contains(r#"<image href="unterminated"#));
        assert!(!output.contains("./my%20icon.svg"));
        assert!(!output.contains("https://example.com/a%20b.png"));

        let empty = r#"<image href=""/>"#.repeat(5000);
        assert!(raster_preview(empty.as_bytes(), &options).is_ok());

        let encoded_network = raster_preview(
            br#"<svg><image href="%2f%2fexample.com/photo.png"/></svg>"#,
            &d2_rs_render::RenderOptions::default(),
        )
        .unwrap_err();
        assert_eq!(
            encoded_network,
            "imageasset: classify source \"%2f%2fexample.com/photo.png\": encoded network-path references are unsupported"
        );
        let encoded_unc = raster_preview(
            br#"<svg><image href="%5c%5cserver/share.svg"/></svg>"#,
            &d2_rs_render::RenderOptions::default(),
        )
        .unwrap_err();
        assert!(encoded_unc.contains("encoded network-path references are unsupported"));

        let mut http_only = d2_rs_render::RenderOptions::default();
        http_only
            .asset_data
            .insert("https://example.com/a b.png".into(), png);
        let http_err = raster_preview(
            br#"<svg><image href="https://example.com/a%20b.png"/></svg>"#,
            &http_only,
        )
        .unwrap_err();
        assert!(
            http_err.contains("was not resolved"),
            "HTTP percent-encoding must stay literal: {http_err}"
        );
    }
}
