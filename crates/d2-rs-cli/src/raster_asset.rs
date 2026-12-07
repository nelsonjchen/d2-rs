// SPDX-License-Identifier: MPL-2.0
//! Source D2 master 6a7b48378 lib/imageasset (Resolver.Resolve/classifySource/
//! loadLocal/loadHTTP, SourceError), lib/localfile (Unrestricted policy) and
//! d2scenebuild.preflightAssets. SVG bundling and raster preflight both use
//! ResolveReference on the renderer's `icon.String()`; compiler paths use
//! Resolve. Errors retain their availability kind until the caller's boundary.
use super::*;
use d2_rs_core::stable_sort::StableSort;

/// One probed imageasset.Resource: its retained bytes and MIME type.
pub(super) struct Resolved {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}

/// Resolution outcome. `Unavailable` carries the full SourceError text of an
/// imageasset.ErrUnavailable failure (missing file, transport failure,
/// non-200 status), which raster preflight tolerates and imgbundler reports.
pub(super) enum Outcome {
    Data(Resolved),
    Unavailable(String),
}

fn context() -> Result<(), String> {
    match watch::active_cancellation_token().and_then(|token| token.error()) {
        Some(error) => Err(error.to_string()),
        None => Ok(()),
    }
}

fn go_quote(value: &str) -> String {
    d2_rs_core::quote_go_bytes(value.as_bytes())
}

/// imageasset.SourceError.Error.
fn source_error(op: &str, label: &str, detail: impl std::fmt::Display) -> String {
    format!("imageasset: {op} {}: {detail}", go_quote(label))
}

/// imageasset.uriScheme.
pub(super) fn uri_scheme(value: &str) -> Option<&str> {
    let bytes = value.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    for (index, byte) in bytes.iter().enumerate().skip(1) {
        if *byte == b':' {
            return Some(&value[..index]);
        }
        if !(byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.')) {
            return None;
        }
    }
    None
}

/// url.URL.String after imageasset.displaySource removes userinfo, query and
/// fragment (and url.Parse lowercases the scheme). Opaque URIs are redacted.
fn display_uri(scheme: &str, value: &str) -> String {
    let rest = &value[scheme.len() + 1..];
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let scheme = scheme.to_ascii_lowercase();
    if let Some(hierarchical) = rest.strip_prefix("//") {
        let (authority, path) = hierarchical
            .find('/')
            .map_or((hierarchical, ""), |slash| hierarchical.split_at(slash));
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        format!("{scheme}://{host}{path}")
    } else if rest.is_empty() || rest.starts_with('/') {
        format!("{scheme}:{rest}")
    } else {
        format!("{scheme}:<redacted>")
    }
}

/// imageasset.displaySource for non-data sources.
fn display_source(source: &str) -> String {
    if source.starts_with("//") {
        return "<network-path reference>".into();
    }
    if source.len() > 64 * 1024 {
        return "<oversized source locator>".into();
    }
    match uri_scheme(source) {
        Some(scheme) if !Path::new(source).is_absolute() => {
            if source.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
                "<malformed URI>".into()
            } else {
                display_uri(scheme, source)
            }
        }
        _ => source.to_owned(),
    }
}

/// imageasset's MIME type for a probed resource (probe.go mimeForFormat and
/// svgResource).
pub(super) fn resource_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        "image/svg+xml"
    }
}

fn probe(
    icon: &str,
    label: &str,
    mime_hint: Option<&str>,
    bytes: &[u8],
) -> Result<Resolved, String> {
    let bytes = d2_rs_export::prepare_image_asset_bytes(icon, mime_hint, bytes)
        .map_err(|error| source_error("probe", label, error))?;
    // imageasset/probe.go probeRaster: rasterimage.Config validates every
    // raster container before any limit: GIF framing through the trailer,
    // JPEG EXIF orientation and frame header, and a WebP animation's first
    // frame. prepare_image_asset_bytes has already checked PNG this way.
    use d2_rs_math::svg_image_config as config;
    let checked = match resource_mime(&bytes) {
        "image/gif" => Some(("GIF", config::gif_config(&bytes, None))),
        "image/jpeg" => Some(("JPEG", config::jpeg_config(&bytes, None))),
        "image/webp" => Some(("WEBP", config::webp_config(&bytes, None))),
        _ => None,
    };
    if let Some((format, Err(error))) = checked {
        return Err(source_error(
            "probe",
            label,
            format!("malformed {format} image: {error}"),
        ));
    }
    validate_asset_bytes("resolved-image", &bytes)
        .map_err(|error| source_error("probe", label, error))?;
    Ok(Resolved {
        mime: resource_mime(&bytes),
        bytes,
    })
}

/// imageasset.Resolver.Resolve with the CLI's file and network policies.
/// Compiler and raster paths pass the raw source; they must not unescape it.
pub(super) fn resolve(icon: &str, base: &Path, files: &ImageLocalFiles) -> Result<Outcome, String> {
    resolve_at(icon, base, files, false)
}

/// imageasset.Resolver.ResolveReference. The SVG bundler loads a renderer href
/// (`url.URL.String`), so local references decode path escapes. The file policy
/// is the same as Resolve.
pub(super) fn resolve_reference(
    icon: &str,
    base: &Path,
    files: &ImageLocalFiles,
) -> Result<Outcome, String> {
    resolve_at(icon, base, files, true)
}

fn resolve_at(
    icon: &str,
    base: &Path,
    files: &ImageLocalFiles,
    reference: bool,
) -> Result<Outcome, String> {
    context()?;
    if icon.is_empty() {
        return Err(source_error("classify source", "", "empty source"));
    }
    if icon.len() > 64 * 1024 {
        return Err(source_error(
            "classify source",
            &display_source(icon),
            format!("source locator bytes {} exceeds limit 65536", icon.len()),
        ));
    }
    if icon.starts_with("//") {
        return Err(source_error(
            "classify source",
            &display_source(icon),
            "network-path references beginning with // are unsupported; use an explicit http:// or https:// URL",
        ));
    }
    if has_http_asset_scheme(icon) {
        let canonical = icon.split('#').next().unwrap_or(icon);
        let parsed = reqwest::Url::parse(canonical).map_err(|_| {
            source_error("classify source", &display_source(icon), "invalid HTTP URL")
        })?;
        if parsed.host_str().is_none_or(str::is_empty) {
            return Err(source_error(
                "classify source",
                &display_source(icon),
                "HTTP URL has no host",
            ));
        }
        let label = display_source(canonical);
        // Separate resolver namespace from the legacy SVG cache; the network
        // policy is part of the effective namespace (imageasset.New).
        let policy = if http_asset::allow_private_network() {
            "private-network"
        } else {
            "public-only"
        };
        let key = format!("d2cli/imageasset/v1/default-http:{policy}:{canonical}");
        if let Some(asset) = watch::cached_remote_asset_data(&key) {
            return Ok(Outcome::Data(Resolved {
                mime: resource_mime(&asset.bytes),
                bytes: asset.bytes,
            }));
        }
        let fetched = http_asset::fetch_raster(
            canonical,
            std::time::Duration::from_secs(60),
            watch::active_cancellation_token(),
        );
        context()?;
        let (bytes, encoding, content_type) = match fetched {
            Ok(result) => result,
            Err(error) if error.unavailable => {
                return Ok(Outcome::Unavailable(source_error(
                    "load",
                    &label,
                    error.message,
                )));
            }
            Err(error) => return Err(source_error("load", &label, error.message)),
        };
        let bytes = decode_remote_content_encoding(bytes, &encoding)
            .map_err(|error| source_error("load", &label, error))?;
        let resolved = probe(icon, &label, content_type.as_deref(), &bytes)?;
        context()?;
        watch::cache_remote_asset_data(
            &key,
            &AssetData {
                bytes: resolved.bytes.clone(),
                content_type,
            },
        );
        return Ok(Outcome::Data(resolved));
    }
    if let Some(scheme) = uri_scheme(icon).filter(|_| !Path::new(icon).is_absolute()) {
        return Err(source_error(
            "classify source",
            &display_source(icon),
            format!("unsupported URI scheme {}", go_quote(scheme)),
        ));
    }
    // classifySource unescapes only after the scheme checks, and only for
    // ResolveReference. A decoded `//` or `\\` is rejected before join.
    let decoded = if reference {
        match reference_local_path(icon) {
            ReferencePath::EncodedNetwork => {
                return Err(source_error(
                    "classify source",
                    &display_source(icon),
                    "encoded network-path references are unsupported",
                ));
            }
            ReferencePath::Decoded(path) => Some(path),
            ReferencePath::Raw => None,
        }
    } else {
        None
    };
    let local = decoded.as_deref().unwrap_or(icon);
    let path = Path::new(local);
    let joined = if path.is_absolute() {
        path.to_owned()
    } else {
        base.join(path)
    };
    let resolved = clean_asset_path(&joined);
    if matches!(files, ImageLocalFiles::Denied) {
        files
            .policy_cache_key(&resolved)
            .map_err(|error| source_error("classify source", &display_source(icon), error))?;
    }
    watch::record_dependency(&resolved);
    let display = resolved.to_string_lossy().into_owned();
    let load_error = |detail: String| source_error("load", icon, detail);
    let file = match files.open(&resolved) {
        Ok(file) => file,
        Err(error) => {
            context()?;
            let message = load_error(format!("open local file {}: {error}", go_quote(&display)));
            return if error.unavailable {
                Ok(Outcome::Unavailable(message))
            } else {
                Err(message)
            };
        }
    };
    let length = file.metadata().map(|info| info.len()).unwrap_or_default();
    if length > MAX_ASSET_BYTES {
        return Err(load_error(format!(
            "fetched bytes {length} exceeds limit {MAX_ASSET_BYTES}"
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_ASSET_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| load_error(error.to_string()))?;
    if bytes.len() as u64 > MAX_ASSET_BYTES {
        return Err(load_error(format!(
            "fetched bytes {} exceeds limit {MAX_ASSET_BYTES}",
            bytes.len()
        )));
    }
    context()?;
    // imageasset/resolve.go loadLocal: the MIME hint is
    // mime.TypeByExtension(strings.ToLower(filepath.Ext(path))), and .svgz
    // declares SVG.
    let name = resolved
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let extension = name.rfind('.').map_or("", |dot| &name[dot..]);
    let mime_hint = if extension.eq_ignore_ascii_case(".svgz") {
        Some("image/svg+xml".to_owned())
    } else {
        let lower = String::from_utf8_lossy(&d2_rs_core::ir::go_lowercase(extension.as_bytes()))
            .into_owned();
        d2_rs_render::mime_type_by_extension(&lower)
    };
    probe(icon, icon, mime_hint.as_deref(), &bytes).map(Outcome::Data)
}

/// net/url.PathUnescape for encodePathSegment. `+` is not a space. A malformed
/// `%` keeps the raw reference (classifySource ignores the unescape error).
enum ReferencePath {
    Raw,
    Decoded(String),
    EncodedNetwork,
}

fn reference_local_path(raw: &str) -> ReferencePath {
    let bytes = raw.as_bytes();
    let mut index = 0;
    let mut escapes = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            index += 1;
            continue;
        }
        if index + 2 >= bytes.len()
            || !bytes[index + 1].is_ascii_hexdigit()
            || !bytes[index + 2].is_ascii_hexdigit()
        {
            return ReferencePath::Raw;
        }
        escapes += 1;
        index += 3;
    }
    if escapes == 0 {
        return ReferencePath::Raw;
    }
    let mut decoded = Vec::with_capacity(bytes.len() - 2 * escapes);
    index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            decoded.push((hex_nibble(bytes[index + 1]) << 4) | hex_nibble(bytes[index + 2]));
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    // imageasset/resolve.go: strings.HasPrefix(decoded, "//") || `\\`.
    if decoded.starts_with(b"//") || decoded.starts_with(b"\\\\") {
        return ReferencePath::EncodedNetwork;
    }
    String::from_utf8(decoded)
        .map(ReferencePath::Decoded)
        .unwrap_or(ReferencePath::Raw)
}

fn hex_nibble(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => unreachable!("hex digit checked before decode"),
    }
}

/// Watch-preview lookup after `html.UnescapeString`. HTTP and data URIs stay
/// literal (`classifySource` returns before `PathUnescape`). A local reference
/// decodes path escapes; `//` or `\\` after that decode is the encoded
/// network-path error, not a snapshot miss.
pub(super) enum PreviewLocal {
    Literal,
    Decoded(String),
    EncodedNetwork(String),
}

pub(super) fn preview_local_reference(source: &str) -> PreviewLocal {
    if has_http_asset_scheme(source)
        || source
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        return PreviewLocal::Literal;
    }
    match reference_local_path(source) {
        ReferencePath::Raw => PreviewLocal::Literal,
        ReferencePath::Decoded(path) => PreviewLocal::Decoded(path),
        ReferencePath::EncodedNetwork => PreviewLocal::EncodedNetwork(source_error(
            "classify source",
            &display_source(source),
            "encoded network-path references are unsupported",
        )),
    }
}

/// imageasset.New: BaseDir is filepath.Abs(filepath.Dir(inputPath)), or the
/// working directory for stdin.
pub(super) fn resolver_base(source_args: &[String]) -> PathBuf {
    let source_path = source_args
        .iter()
        .find_map(|arg| arg.strip_prefix("--path=").filter(|path| *path != "-"));
    let base = source_path
        .map(|path| Path::new(path).parent().unwrap_or_else(|| Path::new(".")))
        .unwrap_or_else(|| Path::new("."));
    let absolute = if base.is_absolute() {
        base.to_owned()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(base))
            .unwrap_or_else(|_| base.to_owned())
    };
    clean_asset_path(&absolute)
}

/// The scene resolver is called with `icon.String()` (net/url URL.String),
/// then ResolveReference. Preload under that same key.
fn scene_icon_source(icon: &str) -> String {
    d2_rs_language::compiler::import_urls::graph_url_metadata(icon.as_bytes())
        .ok()
        .and_then(|value| serde_json::from_value::<d2_rs_target::Url>(value).ok())
        .map(|url| url.string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| icon.to_owned())
}

/// d2cli/raster.go gifSceneAssetOptions: GIF sessions cap each raster
/// resource at gifMaxFramePixels decoded pixels instead of rasterMaxPixels.
pub(super) const GIF_MAX_DECODED_PIXELS: u64 = 2 * 1024 * 1024;

/// imageasset/probe.go validateDecodedLimits for a session-specific
/// MaxDecodedPixels below the resolver's general raster limit.
fn validate_session_decoded_pixels(
    icon: &str,
    bytes: &[u8],
    max_decoded_pixels: Option<u64>,
) -> Result<(), String> {
    let Some(limit) = max_decoded_pixels else {
        return Ok(());
    };
    if resource_mime(bytes) == "image/svg+xml" {
        return Ok(());
    }
    let Ok(size) = imagesize::blob_size(bytes) else {
        return Ok(());
    };
    let pixels = (size.width as u64).saturating_mul(size.height as u64);
    if pixels <= limit {
        return Ok(());
    }
    let label = if has_http_asset_scheme(icon) {
        display_source(icon.split('#').next().unwrap_or(icon))
    } else {
        icon.to_owned()
    };
    Err(source_error(
        "probe",
        &label,
        format!("decoded pixels {pixels} exceeds limit {limit}"),
    ))
}

/// d2cli.newSceneAssetOptions/gifSceneAssetOptions. Inline preflight uses
/// imageasset's actual load/probe boundary, just like the retained scene.
fn inline_image_resolver(
    base: &Path,
    max_decoded_pixels: Option<u64>,
) -> Result<d2_rs_scenebuild::RasterImageResolver, String> {
    let gif = max_decoded_pixels.is_some();
    d2_rs_scenebuild::RasterImageResolver::new(
        base,
        d2_rs_scenebuild::ImageAssetLimits {
            max_fetched_bytes: MAX_ASSET_BYTES as i64,
            max_encoded_bytes: MAX_ASSET_BYTES as i64,
            max_decompressed_bytes: MAX_ASSET_BYTES as i64,
            max_svg_bytes: 256 << 10,
            max_decoded_width: MAX_DECODED_ASSET_DIMENSION as i64,
            max_decoded_height: MAX_DECODED_ASSET_DIMENSION as i64,
            max_decoded_pixels: max_decoded_pixels.unwrap_or(MAX_DECODED_ASSET_PIXELS as u64)
                as i64,
            max_assets: if gif { 960 } else { 4032 },
            max_cumulative_encoded_bytes: if gif { 64 << 20 } else { 448 << 20 },
            max_cumulative_decoded_bytes: if gif { 128 << 20 } else { 512 << 20 },
        },
        std::sync::Arc::new(d2_rs_scenebuild::UnrestrictedImageFiles::new()),
    )
    .map_err(|e| e.to_string())
}

pub(super) fn inputs<'a>(
    graph: &'a Graph,
    styles: &'a BTreeMap<d2_rs_core::NodeId, compiler::SourceNodeStyle>,
) -> Vec<(String, &'a str)> {
    let mut nodes = graph.nodes().collect::<Vec<_>>();
    nodes.stable_sort_by_key(|(_, node)| {
        let mut parent = node.parent;
        let mut depth = 0;
        while let Some(id) = parent {
            depth += 1;
            parent = graph.node(id).and_then(|node| node.parent);
        }
        depth
    });
    let mut inputs = Vec::new();
    for (id, node) in nodes {
        let Some(style) = styles.get(&id) else {
            continue;
        };
        let Some(icon) = style.icon.as_deref() else {
            continue;
        };
        let opacity = style
            .opacity
            .as_deref()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(1.);
        if opacity == 0.
            && !matches!(
                node.shape,
                d2_rs_core::ShapeKind::Image
                    | d2_rs_core::ShapeKind::Class
                    | d2_rs_core::ShapeKind::SqlTable
            )
        {
            continue;
        }
        inputs.push((
            format!(
                "shape {}",
                d2_rs_core::quote_go_bytes(node.external_id.as_bytes())
            ),
            icon,
        ));
    }
    for (id, _) in graph.edges() {
        // Preflight follows target presence, including url.Parse("").
        // The nonempty accessor is only appropriate when painting an image.
        if let Some(icon) = graph
            .edge_icons
            .get(id.0 as usize)
            .and_then(Option::as_deref)
        {
            let name = d2_rs_core::edge_abs_id(graph, id).expect("live authored edge");
            inputs.push((
                format!("connection {}", d2_rs_core::quote_go_bytes(name.as_bytes())),
                icon,
            ));
        }
    }
    // d2scenebuild/assets.go preflightAssets resolves every labelled legend
    // shape's icon after the board's own shapes and connections. The target
    // legend already omits zero-opacity shapes, so each remaining icon is
    // emitted.
    if let Some(legend) = &graph.legend
        && let Some(source) = legend.source_graph.as_deref()
    {
        for (index, shape) in legend.shapes.iter().enumerate() {
            if shape.label.is_empty() {
                continue;
            }
            let Some(id) = shape.source_node else {
                continue;
            };
            let Some(icon) = source
                .styles
                .get(&id)
                .and_then(|style| style.icon.as_deref())
            else {
                continue;
            };
            let name = source
                .graph
                .node(id)
                .map(|node| node.external_id.as_str())
                .unwrap_or_default();
            inputs.push((
                format!(
                    "legend shape[{index}] {}",
                    d2_rs_core::quote_go_bytes(name.as_bytes())
                ),
                icon,
            ));
        }
    }
    inputs
}

pub(super) fn load_into_options(
    source_args: &[String],
    graph: &Graph,
    styles: &BTreeMap<d2_rs_core::NodeId, compiler::SourceNodeStyle>,
    options: &mut RenderOptions,
    max_decoded_pixels: Option<u64>,
) -> Result<(), String> {
    load_inputs(
        &resolver_base(source_args),
        &inputs(graph, styles),
        options,
        max_decoded_pixels,
    )
}

pub(super) fn load_inputs(
    base: &Path,
    inputs: &[(String, impl AsRef<str>)],
    options: &mut RenderOptions,
    max_decoded_pixels: Option<u64>,
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    let mut inline_resolver = None;
    let files = local_files();
    for (object, icon) in inputs {
        let icon = icon.as_ref();
        context()?;
        // d2cli/raster.go loads every case-insensitive data: URI through the
        // scene resolver (imageasset classifySource uses hasPrefixFold).
        if icon
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
        {
            if !seen.insert(icon.to_owned()) {
                continue;
            }
            if inline_resolver.is_none() {
                inline_resolver = Some(inline_image_resolver(base, max_decoded_pixels)?);
            }
            if let Some(resolver) = &inline_resolver {
                resolver
                    .resolve_with_context(icon, watch::active_cancellation_token().as_ref())
                    .map_err(|e| format!("scene: {object} image asset: {e}"))?;
            }
            continue;
        }
        let source = scene_icon_source(icon);
        if !seen.insert(source.clone()) {
            continue;
        }
        match resolve_reference(&source, base, &files)
            .map_err(|e| format!("scene: {object} image asset: {e}"))?
        {
            Outcome::Data(resolved) => {
                validate_session_decoded_pixels(&source, &resolved.bytes, max_decoded_pixels)
                    .map_err(|e| format!("scene: {object} image asset: {e}"))?;
                options.asset_data.insert(source, resolved.bytes);
            }
            Outcome::Unavailable(_) => {
                options.unavailable_images.insert(source);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_raster_sources_use_scene_sniffing_and_probe_errors() {
        // d2cli.newSceneAssetOptions -> imageasset.Resolve/probeRaster,
        // including MIME-independent signature sniffing and redacted labels.
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[30, 90, 180, 255])
                .unwrap();
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(&png);
        let render = |mime: &str| {
            let source = format!("a: {{shape: image; icon: \"data:{mime};base64,{encoded}\"}}");
            render_source_format(
                source.as_bytes(),
                &["--engine=dagre".into()],
                ExportFormat::Png,
            )
            .unwrap()
        };
        let expected = render("image/png");
        for mime in ["application/octet-stream", "image/x-png", "text/plain"] {
            assert_eq!(render(mime), expected, "{mime}");
        }
        // imageasset.classifySource matches the data: scheme case-insensitively.
        for scheme in ["DATA", "Data"] {
            let source =
                format!("a: {{shape: image; icon: \"{scheme}:image/png;base64,{encoded}\"}}");
            let output = render_source_format(
                source.as_bytes(),
                &["--engine=dagre".into()],
                ExportFormat::Png,
            )
            .unwrap();
            assert_eq!(output, expected, "{scheme}");
        }
        let encoded = base64::engine::general_purpose::STANDARD
            .encode(b"\x89PNG\r\n\x1a\nnot a complete image");
        for shape in ["", "shape: image;"] {
            // A later invalid source must not mask the first inline error.
            let source = format!(
                "a: {{{shape} icon: \"data:image/png;base64,{encoded}\"}}\nb.icon: ftp://example.invalid/image.png"
            );
            let error = render_source_format(
                source.as_bytes(),
                &["--engine=dagre".into()],
                ExportFormat::Png,
            )
            .unwrap_err();
            assert_eq!(
                error,
                "scene: shape \"a\" image asset: imageasset: probe \"data:image/png\": malformed PNG image: truncated PNG chunk data"
            );
        }
    }

    #[test]
    fn empty_icons_keep_source_target_presence_and_exact_raster_errors() {
        for (source, expected) in [
            (
                b"a -> b: {icon: \"\"}".as_slice(),
                "scene: connection \"(a -> b)[0]\" image asset: imageasset: classify source \"\": empty source",
            ),
            (
                b"a: {icon: \"\"}".as_slice(),
                "scene: shape \"a\" image asset: imageasset: classify source \"\": empty source",
            ),
        ] {
            let error = render_source_format(source, &["--engine=dagre".into()], ExportFormat::Png)
                .unwrap_err();
            assert_eq!(error, expected);
        }
    }

    #[test]
    fn local_unavailability_retries_and_malformed_or_directory_stays_fatal() {
        let root =
            std::env::temp_dir().join(format!("d2-raster-unavailable-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let name = "missing.svg";
        let files = local_files();
        assert!(matches!(
            resolve(name, &root, &files).unwrap(),
            Outcome::Unavailable(_)
        ));
        std::fs::write(
            root.join(name),
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\"/>",
        )
        .unwrap();
        assert!(matches!(
            resolve(name, &root, &files).unwrap(),
            Outcome::Data(_)
        ));
        std::fs::write(root.join("malformed.png"), b"not an image").unwrap();
        assert!(resolve("malformed.png", &root, &files).is_err());
        assert!(resolve(".", &root, &files).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn local_gif_probe_validates_container_framing() {
        // imageasset.probeRaster -> rasterimage.Config scans GIF blocks
        // through the trailer even when bundling never decodes pixels.
        let root = std::env::temp_dir().join(format!("d2-raster-gif-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let frame = base64::engine::general_purpose::STANDARD
            .decode("R0lGODlhAgACAIAAAO5gIBh42CwAAAAAAgACAAACBATDEAUA")
            .unwrap();
        let mut valid = frame.clone();
        valid.push(b';');
        let mut truncated = frame.clone();
        truncated.extend_from_slice(b",\0\0\0\0\x02\0\x02\0\0\x01\x04\x04\xc3");
        for (bytes, expected) in [
            (frame, Some("missing GIF trailer")),
            (truncated, Some("truncated GIF sub-block data")),
            (valid, None),
        ] {
            std::fs::write(root.join("asset.gif"), &bytes).unwrap();
            match (resolve("./asset.gif", &root, &local_files()), expected) {
                (Ok(Outcome::Data(_)), None) => {}
                (Err(error), Some(detail)) => assert_eq!(
                    error,
                    format!("imageasset: probe \"./asset.gif\": malformed GIF image: {detail}")
                ),
                (other, _) => panic!("{expected:?}: {:?}", other.map(|_| ())),
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resolve_reference_unescapes_and_resolve_keeps_the_literal_name() {
        let root = std::env::temp_dir().join(format!("d2-ref-unescape-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
        std::fs::write(root.join("my icon.svg"), svg).unwrap();
        std::fs::write(root.join("café.svg"), svg).unwrap();
        std::fs::write(root.join("a%20b.svg"), svg).unwrap();
        std::fs::write(root.join("a b.svg"), svg).unwrap();
        std::fs::write(root.join("my+icon.svg"), svg).unwrap();
        std::fs::write(root.join("100%.svg"), svg).unwrap();
        std::fs::write(root.join("%ff"), svg).unwrap();
        let files = local_files();
        assert!(matches!(
            resolve_reference("./my%20icon.svg", &root, &files).unwrap(),
            Outcome::Data(_)
        ));
        assert!(matches!(
            resolve_reference("./caf%C3%A9.svg", &root, &files).unwrap(),
            Outcome::Data(_)
        ));
        // ResolveReference of an already-encoded name opens the decoded file.
        assert!(matches!(
            resolve_reference("./a%20b.svg", &root, &files).unwrap(),
            Outcome::Data(_)
        ));
        // Resolve, used by raster and compiler paths, keeps the literal name.
        assert!(matches!(
            resolve("./a%20b.svg", &root, &files).unwrap(),
            Outcome::Data(_)
        ));
        std::fs::remove_file(root.join("a b.svg")).unwrap();
        match resolve_reference("./a%20b.svg", &root, &files).unwrap() {
            Outcome::Unavailable(error) => {
                assert!(
                    error.contains("/a b.svg"),
                    "decoded open path missing: {error}"
                );
                assert!(
                    error.starts_with("imageasset: load \"./a%20b.svg\":"),
                    "{error}"
                );
            }
            Outcome::Data(_) => panic!("reference resolver inlined the literal percent name"),
        }
        let classify = |source: &str| match resolve_reference(source, &root, &files) {
            Err(error) => error,
            Ok(_) => panic!("expected classify error for {source}"),
        };
        assert_eq!(
            classify("%2f%2fexample.com/photo.png"),
            "imageasset: classify source \"%2f%2fexample.com/photo.png\": encoded network-path references are unsupported"
        );
        assert_eq!(
            classify("%2F%2Fexample.com/photo.png"),
            "imageasset: classify source \"%2F%2Fexample.com/photo.png\": encoded network-path references are unsupported"
        );
        assert_eq!(
            classify("%5c%5cserver/share.svg"),
            "imageasset: classify source \"%5c%5cserver/share.svg\": encoded network-path references are unsupported"
        );
        assert!(classify("%2f%2f%ff").contains("encoded network-path references are unsupported"));
        assert!(matches!(
            resolve_reference("./my+icon.svg", &root, &files).unwrap(),
            Outcome::Data(_)
        ));
        assert!(matches!(
            resolve_reference("./100%.svg", &root, &files).unwrap(),
            Outcome::Data(_)
        ));
        assert!(matches!(
            resolve_reference("%ff", &root, &files).unwrap(),
            Outcome::Data(_)
        ));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scene_icon_source_is_the_string_the_scene_resolves() {
        assert_eq!(scene_icon_source("./my icon.svg"), "./my%20icon.svg");
        assert_eq!(scene_icon_source("./café.svg"), "./caf%C3%A9.svg");
        assert_eq!(scene_icon_source("./a%20b.svg"), "./a%20b.svg");
        assert_eq!(scene_icon_source("./icon.svg"), "./icon.svg");
        assert_eq!(scene_icon_source("./my+icon.svg"), "./my+icon.svg");
        assert_eq!(
            scene_icon_source("%2f%2fexample.com/photo.png"),
            "%2f%2fexample.com/photo.png"
        );
    }
}
