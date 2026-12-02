// SPDX-License-Identifier: MPL-2.0
//! Bundled faces and embedded-font encodings of D2 v0.10.0
//! `d2renderers/d2fonts` (`d2fonts_common.go`, `d2fonts_embed.go`).
//!
//! The TTF assets are byte-identical to `d2renderers/d2fonts/ttf/*` (their
//! SHA-256 digests are `bundled_faces.go`'s `bundledFaceSpecs`, checked by
//! this crate's tests).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use base64::Engine as _;

use crate::woff::{full_woff, sfnt2woff, subset_woff};
use crate::woff2::subset_woff2;

/// `FontFamily` (d2fonts_common.go) for the bundled families.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FontFamily {
    SourceSansPro,
    SourceCodePro,
    HandDrawn,
}

impl FontFamily {
    /// The Go `FontFamily` string value.
    pub fn as_str(self) -> &'static str {
        match self {
            FontFamily::SourceSansPro => "SourceSansPro",
            FontFamily::SourceCodePro => "SourceCodePro",
            FontFamily::HandDrawn => "HandDrawn",
        }
    }

    /// `FontFamily.Font` without the size, which does not select a face.
    pub fn font(self, style: FontStyle) -> Font {
        Font {
            family: self,
            style,
        }
    }
}

/// `FontStyle` (d2fonts_common.go).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FontStyle {
    Regular,
    Bold,
    Semibold,
    Italic,
}

impl FontStyle {
    /// The Go `FontStyle` string value.
    pub fn as_str(self) -> &'static str {
        match self {
            FontStyle::Regular => "regular",
            FontStyle::Bold => "bold",
            FontStyle::Semibold => "semibold",
            FontStyle::Italic => "italic",
        }
    }
}

/// `FontFamilies` (d2fonts_common.go).
pub const FONT_FAMILIES: [FontFamily; 3] = [
    FontFamily::SourceSansPro,
    FontFamily::SourceCodePro,
    FontFamily::HandDrawn,
];

/// `FontStyles` (d2fonts_common.go).
pub const FONT_STYLES: [FontStyle; 4] = [
    FontStyle::Regular,
    FontStyle::Bold,
    FontStyle::Semibold,
    FontStyle::Italic,
];

/// `Font` (d2fonts_common.go) restricted to the face-selecting fields.
/// d2svg always looks fonts up with `Size` 0, the registry key size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Font {
    pub family: FontFamily,
    pub style: FontStyle,
}

const DATA_URI_PREFIX: &str = "data:application/font-woff;base64,";
const WOFF2_DATA_URI_PREFIX: &str = "data:font/woff2;base64,";

static SOURCE_SANS_PRO_REGULAR: &[u8] = include_bytes!("../assets/SourceSansPro-Regular.ttf");
static SOURCE_SANS_PRO_BOLD: &[u8] = include_bytes!("../assets/SourceSansPro-Bold.ttf");
static SOURCE_SANS_PRO_SEMIBOLD: &[u8] = include_bytes!("../assets/SourceSansPro-Semibold.ttf");
static SOURCE_SANS_PRO_ITALIC: &[u8] = include_bytes!("../assets/SourceSansPro-Italic.ttf");
static SOURCE_CODE_PRO_REGULAR: &[u8] = include_bytes!("../assets/SourceCodePro-Regular.ttf");
static SOURCE_CODE_PRO_BOLD: &[u8] = include_bytes!("../assets/SourceCodePro-Bold.ttf");
static SOURCE_CODE_PRO_SEMIBOLD: &[u8] = include_bytes!("../assets/SourceCodePro-Semibold.ttf");
static SOURCE_CODE_PRO_ITALIC: &[u8] = include_bytes!("../assets/SourceCodePro-Italic.ttf");
static FUZZY_BUBBLES_REGULAR: &[u8] = include_bytes!("../assets/FuzzyBubbles-Regular.ttf");
static FUZZY_BUBBLES_BOLD: &[u8] = include_bytes!("../assets/FuzzyBubbles-Bold.ttf");

/// `FontFaces.Get(font)` as registered by `d2fonts_embed.go`'s `init`.
/// HandDrawn has no italic or semibold; Go reuses Regular and Bold.
pub fn font_face(font: Font) -> &'static [u8] {
    use FontFamily::*;
    use FontStyle::*;
    match (font.family, font.style) {
        (SourceSansPro, Regular) => SOURCE_SANS_PRO_REGULAR,
        (SourceSansPro, Bold) => SOURCE_SANS_PRO_BOLD,
        (SourceSansPro, Semibold) => SOURCE_SANS_PRO_SEMIBOLD,
        (SourceSansPro, Italic) => SOURCE_SANS_PRO_ITALIC,
        (SourceCodePro, Regular) => SOURCE_CODE_PRO_REGULAR,
        (SourceCodePro, Bold) => SOURCE_CODE_PRO_BOLD,
        (SourceCodePro, Semibold) => SOURCE_CODE_PRO_SEMIBOLD,
        (SourceCodePro, Italic) => SOURCE_CODE_PRO_ITALIC,
        (HandDrawn, Regular | Italic) => FUZZY_BUBBLES_REGULAR,
        (HandDrawn, Bold | Semibold) => FUZZY_BUBBLES_BOLD,
    }
}
/// `bundledfont.Is`: the same static backing array, not a copy of its bytes.
pub(crate) fn bundled_face(face: &[u8]) -> Option<&'static [u8]> {
    const FACES: &[&[u8]] = &[
        SOURCE_SANS_PRO_REGULAR,
        SOURCE_SANS_PRO_BOLD,
        SOURCE_SANS_PRO_SEMIBOLD,
        SOURCE_SANS_PRO_ITALIC,
        SOURCE_CODE_PRO_REGULAR,
        SOURCE_CODE_PRO_BOLD,
        SOURCE_CODE_PRO_SEMIBOLD,
        SOURCE_CODE_PRO_ITALIC,
        FUZZY_BUBBLES_REGULAR,
        FUZZY_BUBBLES_BOLD,
    ];
    FACES.iter().copied().find(|candidate| {
        std::ptr::eq(face.as_ptr(), candidate.as_ptr()) && face.len() == candidate.len()
    })
}

/// `FontEncodings.Get(font)` as registered by `d2fonts_embed.go`.
///
/// For eight of the twelve registrations the embedded
/// `encoded/*.txt` file is exactly the data-URI prefix followed by the
/// standard base64 of the bundled TTF (verified against the pinned files by
/// `tools/font-subset-oracle encodings`), so it is derived here. SourceSansPro
/// Semibold and SourceCodePro Bold/Semibold/Italic instead embed real WOFF
/// files produced by an external converter that cannot be reproduced from
/// the TTF; they are not carried and this returns `None` for them. Those
/// encodings are only reachable through `GetEncodedSubset`'s fallback, which
/// the bundled faces never take (see the crate tests).
pub fn font_encoding(font: Font) -> Option<String> {
    use FontFamily::*;
    use FontStyle::*;
    match (font.family, font.style) {
        (SourceSansPro, Semibold) | (SourceCodePro, Bold | Semibold | Italic) => None,
        _ => Some(encode_data_uri(font_face(font))),
    }
}

/// `GetEncodedFull` for bundled TTF-backed encodings. Cache one complete WOFF
/// per physical face, with the legacy URI as a fallback if compression fails.
pub fn bundled_full_encoding(font: Font) -> Option<&'static str> {
    use FontFamily::*;
    use FontStyle::*;
    static ENCODINGS: [OnceLock<String>; 6] = [const { OnceLock::new() }; 6];
    let index = match (font.family, font.style) {
        (SourceSansPro, Regular) => 0,
        (SourceSansPro, Bold) => 1,
        (SourceSansPro, Italic) => 2,
        (SourceCodePro, Regular) => 3,
        (HandDrawn, Regular | Italic) => 4,
        (HandDrawn, Bold | Semibold) => 5,
        (SourceSansPro, Semibold) | (SourceCodePro, Bold | Semibold | Italic) => return None,
    };
    Some(ENCODINGS[index].get_or_init(|| {
        let face = font_face(font);
        match full_woff(face) {
            Ok(woff) => encode_data_uri(&woff),
            Err(_) => encode_data_uri(face),
        }
    }))
}
/// `d2fonts.AppendixEncoding`. ASCII footnotes and bold marker numbers use
/// the precomputed appendix WOFF2. Other styles fall back to `GetEncodedFull`.
pub fn appendix_encoding(style: FontStyle) -> Option<&'static str> {
    static REGULAR: LazyLock<String> = LazyLock::new(|| {
        encode_data_uri_with(
            WOFF2_DATA_URI_PREFIX,
            include_bytes!("../assets/D2Appendix-Regular.woff2"),
        )
    });
    static BOLD: LazyLock<String> = LazyLock::new(|| {
        encode_data_uri_with(
            WOFF2_DATA_URI_PREFIX,
            include_bytes!("../assets/D2Appendix-Bold.woff2"),
        )
    });
    match style {
        FontStyle::Regular => Some(REGULAR.as_str()),
        FontStyle::Bold => Some(BOLD.as_str()),
        _ => bundled_full_encoding(Font {
            family: FontFamily::SourceSansPro,
            style,
        }),
    }
}

fn encode_data_uri(woff: &[u8]) -> String {
    encode_data_uri_with(DATA_URI_PREFIX, woff)
}

fn encode_data_uri_with(prefix: &str, bytes: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut uri = String::with_capacity(prefix.len() + encoded.len());
    uri.push_str(prefix);
    uri.push_str(&encoded);
    uri
}

#[derive(Clone)]
struct RegisteredFace {
    face: std::sync::Arc<[u8]>,
    encoding: Option<String>,
    /// Static bundled backing when registration did not copy the face.
    bundled: Option<&'static [u8]>,
}

type FontRegistry = std::collections::BTreeMap<(String, FontStyle), RegisteredFace>;

fn registry() -> &'static std::sync::Mutex<FontRegistry> {
    static REGISTRY: std::sync::OnceLock<std::sync::Mutex<FontRegistry>> =
        std::sync::OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// d2fonts.AddFontFamily. Each missing style inherits SourceSansPro, including
/// when the registered family is used as a diagram's monospace family.
pub fn add_font_family(
    name: &str,
    regular: Option<&[u8]>,
    italic: Option<&[u8]>,
    bold: Option<&[u8]>,
    semibold: Option<&[u8]>,
) -> Result<String, String> {
    let mut registered = registry().lock().unwrap();
    for (style, supplied) in [
        (FontStyle::Regular, regular),
        (FontStyle::Italic, italic),
        (FontStyle::Bold, bold),
        (FontStyle::Semibold, semibold),
    ] {
        let key = (name.to_owned(), style);
        if let Some(face) = supplied {
            // AddFontStyle installs the face before attempting WOFF encoding.
            // Preserve that partial registration if encoding fails.
            let bundled = bundled_face(face);
            let entry = registered
                .entry(key.clone())
                .or_insert_with(|| RegisteredFace {
                    face: face.into(),
                    encoding: None,
                    bundled,
                });
            entry.face = face.into();
            entry.bundled = bundled;
            let encoded = sfnt2woff(face)
                .map_err(|error| format!("failed to encode ttf to woff: {error}"))?;
            registered.get_mut(&key).unwrap().encoding = Some(encode_data_uri(&encoded));
        } else {
            let fallback = FontFamily::SourceSansPro.font(style);
            let fallback = registered
                .get(&(fallback.family.as_str().to_owned(), style))
                .cloned()
                .unwrap_or_else(|| {
                    let face = font_face(fallback);
                    RegisteredFace {
                        face: face.into(),
                        encoding: font_encoding(fallback),
                        bundled: Some(face),
                    }
                });
            registered.insert(key, fallback);
        }
    }
    Ok(name.to_owned())
}

/// d2target.validateRenderFontFamily checks all four face registrations.
pub fn is_registered_family(name: &str) -> bool {
    let registered = registry().lock().unwrap();
    FONT_STYLES.iter().all(|&style| {
        registered.get(&(name.to_owned(), style)).map_or_else(
            || FONT_FAMILIES.iter().any(|family| family.as_str() == name),
            |face| !face.face.is_empty(),
        )
    })
}

/// FontFaces.Lookup for string families. Own the snapshot so re-registration
/// cannot invalidate a face while a renderer parses it.
pub fn registered_font_face(name: &str, style: FontStyle) -> Option<std::sync::Arc<[u8]>> {
    if let Some(face) = registry().lock().unwrap().get(&(name.to_owned(), style)) {
        return Some(face.face.clone());
    }
    FONT_FAMILIES
        .iter()
        .find(|family| family.as_str() == name)
        .map(|family| font_face(family.font(style)).into())
}

/// Byte length and SHA-256 of a bundled face, precomputed from the embedded
/// TTFs so authenticating the registry needs no hashing at startup.
fn builtin_face_digest(font: Font) -> (usize, [u8; 32]) {
    use FontFamily::*;
    use FontStyle::*;
    let (size, hex) = match (font.family, font.style) {
        (SourceSansPro, Regular) => (
            248_504,
            "a4c07a3a09edc71a053d3ed78d69ff1ad42f2f1f6b9f11090bde7cf618355c78",
        ),
        (SourceSansPro, Bold) => (
            247_784,
            "f205fb64af917c37b60b64a95e0eac3a9e5bb9849fa07c2f2c2a0463d55589e8",
        ),
        (SourceSansPro, Semibold) => (
            253_832,
            "72bf9aa2e78b8c78444ae74b6be09411d5fb5bf0eb9bcdfd47082cc5d9b536df",
        ),
        (SourceSansPro, Italic) => (
            109_604,
            "bd77181e59a8f0f3ea2bae01ba13102e4cd8f3b4ce3a7fa29be4bda9b3c9fa9c",
        ),
        (SourceCodePro, Regular) => (
            138_680,
            "f144137f557805c7327fc4b14d1d730f6e1822e0124170251ff1bcd723a693f1",
        ),
        (SourceCodePro, Bold) => (
            119_648,
            "c2aabd3830bd19420670a395c4df30596e950c53f4616445107a114046b9e618",
        ),
        (SourceCodePro, Semibold) => (
            138_208,
            "1b61c980d75de8216228a2603bcabe51394013452df26a04c99326bbc035c5a5",
        ),
        (SourceCodePro, Italic) => (
            101_260,
            "c33aca4e40836061acb34f47653db900f1030c82310a2ed08a6dcbf3cec33705",
        ),
        (HandDrawn, Regular | Italic) => (
            145_008,
            "3d2e4938c48dca0484bff9b746d0935048548072ebb1a89bc3933a65540e7b98",
        ),
        (HandDrawn, Bold | Semibold) => (
            139_528,
            "92478cf4c07457181b46ea7d6a5535af984c9f05fccbefc8a7ea343ec630d711",
        ),
    };
    let mut digest = [0_u8; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).expect("hex digest");
    }
    (size, digest)
}

/// `registered_font_face` as an owned buffer, copying a bundled face once.
pub fn registered_font_face_vec(name: &str, style: FontStyle) -> Option<Vec<u8>> {
    if let Some(face) = registry().lock().unwrap().get(&(name.to_owned(), style)) {
        return Some(face.face.to_vec());
    }
    FONT_FAMILIES
        .iter()
        .find(|family| family.as_str() == name)
        .map(|family| font_face(family.font(style)).to_vec())
}

/// The size and SHA-256 of the face `registered_font_face` returns, without
/// copying or hashing it, when that face is an unmodified bundled one; None
/// for an explicit process registration or an unknown family.
pub fn registered_font_face_digest(name: &str, style: FontStyle) -> Option<(usize, [u8; 32])> {
    if registry()
        .lock()
        .unwrap()
        .contains_key(&(name.to_owned(), style))
    {
        return None;
    }
    FONT_FAMILIES
        .iter()
        .find(|family| family.as_str() == name)
        .map(|family| builtin_face_digest(family.font(style)))
}

/// Font.GetEncodedSubset for a string family, including registered families.
/// The registry lock also keeps a re-registration from changing a face midway
/// through the source-defined subsetting/fallback operation.
pub fn registered_encoded_subset(name: &str, style: FontStyle, corpus: &str) -> Option<String> {
    registered_encoded_subset_shared(name, style, corpus).map(Arc::unwrap_or_clone)
}

/// Borrow cached encodings across SVG renders without copying the data URI.
pub fn registered_encoded_subset_shared(
    name: &str,
    style: FontStyle,
    corpus: &str,
) -> Option<Arc<String>> {
    let registered = registry().lock().unwrap();
    if let Some(registered) = registered.get(&(name.to_owned(), style)) {
        let bundled = registered.bundled.is_some();
        return match subset_woff(&registered.face, &sorted_unique_chars(corpus), bundled) {
            Ok(woff) => Some(encode_data_uri(&woff)),
            Err(_) => registered.encoding.clone(),
        }
        .map(Arc::new);
    }
    drop(registered);
    FONT_FAMILIES
        .iter()
        .find(|family| family.as_str() == name)?
        .font(style)
        .get_encoded_subset_shared(corpus)
}
/// `Font.GetSVGEncodedSubset` for a string family. Bundled faces use WOFF2;
/// a runtime registration stays on `SubsetWOFF`.
pub fn registered_svg_encoded_subset_shared(
    name: &str,
    style: FontStyle,
    corpus: &str,
) -> Option<Arc<String>> {
    let registered = registry().lock().unwrap();
    if let Some(face) = registered.get(&(name.to_owned(), style)) {
        if let Some(static_face) = face.bundled {
            drop(registered);
            return encode_static_subset(static_face, corpus, true);
        }
        return match subset_woff(&face.face, &sorted_unique_chars(corpus), false) {
            Ok(woff) => Some(encode_data_uri(&woff)),
            Err(_) => face.encoding.clone(),
        }
        .map(Arc::new);
    }
    drop(registered);
    FONT_FAMILIES
        .iter()
        .find(|family| family.as_str() == name)?
        .font(style)
        .encoded_subset_shared(corpus, true)
}

/// Per-render custom families. An absent style in a registered family uses
/// SourceSansPro, including customMono (d2fonts.AddFontFamily).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CustomFonts {
    pub regular: std::collections::BTreeMap<FontStyle, Vec<u8>>,
    pub mono: std::collections::BTreeMap<FontStyle, Vec<u8>>,
}

impl CustomFonts {
    /// Register the CLI's custom and customMono families, retaining the
    /// SourceSansPro fallback for each absent role (d2fonts.AddFontFamily).
    /// Typed scene consumers resolve these same process-wide registrations.
    pub fn register(&self) -> Result<(), String> {
        static REGISTERED: std::sync::Mutex<Option<CustomFonts>> = std::sync::Mutex::new(None);
        if self.regular.is_empty() && self.mono.is_empty() {
            return Ok(());
        }
        let mut registered = REGISTERED.lock().unwrap_or_else(|error| error.into_inner());
        if registered.as_ref() != Some(self) {
            for (name, faces) in [("custom", &self.regular), ("customMono", &self.mono)] {
                if faces.is_empty() {
                    continue;
                }
                let face = |style| faces.get(&style).map(Vec::as_slice);
                add_font_family(
                    name,
                    face(FontStyle::Regular),
                    face(FontStyle::Italic),
                    face(FontStyle::Bold),
                    face(FontStyle::Semibold),
                )?;
            }
            *registered = Some(self.clone());
        }
        Ok(())
    }

    pub fn get_encoded_subset(
        &self,
        mono: bool,
        style: FontStyle,
        corpus: &str,
    ) -> Result<Option<String>, String> {
        self.encoded_subset(mono, style, corpus, false)
    }

    /// `GetSVGEncodedSubset` uses WOFF2 for the bundled face that fills an
    /// unsupplied style in a custom family.
    pub fn get_svg_encoded_subset(
        &self,
        mono: bool,
        style: FontStyle,
        corpus: &str,
    ) -> Result<Option<String>, String> {
        self.encoded_subset(mono, style, corpus, true)
    }

    fn encoded_subset(
        &self,
        mono: bool,
        style: FontStyle,
        corpus: &str,
        svg: bool,
    ) -> Result<Option<String>, String> {
        let faces = if mono { &self.mono } else { &self.regular };
        if faces.is_empty() {
            return Ok(None);
        }
        let fallback = FontFamily::SourceSansPro.font(style);
        let encoded = if let Some(face) = faces.get(&style) {
            subset_woff(face, &sorted_unique_chars(corpus), false)
                .or_else(|_| sfnt2woff(face))
                .ok()
                .map(|woff| encode_data_uri(&woff))
        } else {
            fallback
                .encoded_subset_shared(corpus, svg)
                .map(Arc::unwrap_or_clone)
        };
        encoded
            .map(Some)
            .ok_or_else(|| format!("custom font subset failed for {style:?}"))
    }
}

/// The deduplicated characters of `corpus` in first-appearance order.
pub fn unique_chars(corpus: &str) -> String {
    let mut seen = HashSet::new();
    corpus.chars().filter(|c| seen.insert(*c)).collect()
}

fn sorted_unique_chars(corpus: &str) -> String {
    let mut chars: Vec<char> = corpus.chars().collect::<HashSet<_>>().into_iter().collect();
    chars.sort_unstable();
    chars.into_iter().collect()
}

#[derive(Default)]
struct EncodedSubsets {
    entries: HashMap<(usize, String, bool), Arc<String>>,
    bytes: usize,
}

// d2fonts_common.go retains the sorted character set and encoded URI in an
// 8 MiB cache. Runtime registrations can be replaced and bypass the cache.
const MAX_ENCODED_SUBSETS_SIZE: usize = 8 << 20;
static ENCODED_SUBSETS: LazyLock<Mutex<EncodedSubsets>> = LazyLock::new(Default::default);

impl Font {
    /// `Font.GetEncodedSubset` (d2fonts_common.go): a WOFF data URI of the
    /// face subset to the characters of `corpus`.
    ///
    /// Falls back to the full encoding if the face cannot be subset.
    pub fn get_encoded_subset(&self, corpus: &str) -> Option<String> {
        self.encoded_subset_shared(corpus, false)
            .map(Arc::unwrap_or_clone)
    }

    fn get_encoded_subset_shared(&self, corpus: &str) -> Option<Arc<String>> {
        self.encoded_subset_shared(corpus, false)
    }

    fn encoded_subset_shared(&self, corpus: &str, svg: bool) -> Option<Arc<String>> {
        encode_static_subset(font_face(*self), corpus, svg)
            .or_else(|| bundled_full_encoding(*self).map(|encoding| Arc::new(encoding.to_owned())))
    }
}

fn encode_static_subset(face: &'static [u8], corpus: &str, svg: bool) -> Option<Arc<String>> {
    let key = (face.as_ptr().addr(), sorted_unique_chars(corpus), svg);
    let mut cache = ENCODED_SUBSETS.lock().unwrap();
    if let Some(encoded) = cache.entries.get(&key) {
        return Some(Arc::clone(encoded));
    }
    let (bytes, prefix) = if svg {
        match subset_woff2(face, &key.1, true) {
            Ok(woff2) => (woff2, WOFF2_DATA_URI_PREFIX),
            Err(_) => subset_woff(face, &key.1, true)
                .ok()
                .map(|woff| (woff, DATA_URI_PREFIX))?,
        }
    } else {
        (subset_woff(face, &key.1, true).ok()?, DATA_URI_PREFIX)
    };
    let encoded = Arc::new(encode_data_uri_with(prefix, &bytes));
    let size = key.1.len() + encoded.len();
    if size <= MAX_ENCODED_SUBSETS_SIZE {
        if cache.bytes + size > MAX_ENCODED_SUBSETS_SIZE {
            cache.entries.clear();
            cache.bytes = 0;
        }
        cache.entries.insert(key, Arc::clone(&encoded));
        cache.bytes += size;
    }
    Some(encoded)
}

#[cfg(test)]
mod builtin_face_digest_tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn bundled_subsets_share_encodings_by_face_and_sorted_characters() {
        let regular =
            registered_encoded_subset_shared("HandDrawn", FontStyle::Regular, "ababé").unwrap();
        let italic =
            registered_encoded_subset_shared("HandDrawn", FontStyle::Italic, "ébba").unwrap();
        let bold = registered_encoded_subset_shared("HandDrawn", FontStyle::Bold, "abé").unwrap();
        assert!(Arc::ptr_eq(&regular, &italic));
        assert_ne!(regular, bold);
    }
    /// Pinned D2 v0.10.1 `font.SubsetWOFF` / `font.SubsetWOFF2` on
    /// `FontFaces.Get` for these corpora (`/tmp/woff-oracle`, module
    /// `github.com/d2lang/d2` at the v0.10.1 tree).
    #[test]
    fn bundled_woff_and_woff2_match_v0101_go() {
        let cases = [
            (
                FontFamily::SourceSansPro,
                FontStyle::Regular,
                "ab",
                "7ffddccbc58696527cdb951de25c5ed6f5562c71b3ca582d222dc322b647d1b9",
                "974fe217451cd1f4f8d8e191d29de0ea88e05ba2753e6b2c7a2bc43bae17f12e",
            ),
            (
                FontFamily::SourceSansPro,
                FontStyle::Regular,
                "a -> b",
                "d80a6b8693189653b8f8138447e747af15984b77d9c60ecbcdf26ff787c7ed00",
                "c29055ae29d57568e7cb61997ba3f54828cd1ae97a7ad104a2a5a8e6351105a2",
            ),
            (
                FontFamily::SourceSansPro,
                FontStyle::Bold,
                "Hello",
                "bdf89e2572dc8c7d3e14fcb298d118b5b900757a27c87c04d2e964f33f7cb01d",
                "714690252587c357ccb9acdaa4f0e5414b3931f220a4adeb1ff997f51242c4aa",
            ),
            (
                FontFamily::SourceCodePro,
                FontStyle::Regular,
                "x := 1",
                "2bb9a2bbe75bc8018284ce56e3ade71723a7ba5f738c77f865f85049f9631f5c",
                "14126334959f8f66d07a58591d18af768039a6bb24ba170225c6770a2db7147b",
            ),
            (
                FontFamily::HandDrawn,
                FontStyle::Regular,
                "sketch",
                "75d74f073084c637e71674275532ebef0d1d70f21a518778cf383adbfae0d0be",
                "412162a5e6be5a06b7e68b808a4338bcf5fb93fa1d1a350cd358afc77e089ccd",
            ),
            (
                FontFamily::SourceSansPro,
                FontStyle::Italic,
                "",
                "73992840eb47d51973deb6e03561710617960fc57ccfe14ad9ea011b2058e537",
                "50369e714fc6be6883cd7b54e743030f17f7291e35476480467cd6e2a0e2beaa",
            ),
            (
                FontFamily::SourceSansPro,
                FontStyle::Regular,
                "Ж é 漢",
                "4e370224c477ed957cbd2042ce501258b2412c390f74dbefb38203a7b8ddd080",
                "1b33c8a2a55d41a32a031b3230595c1a6ced3f6aba8a0003ce767b057f30b870",
            ),
        ];
        for (family, style, corpus, woff_sha, woff2_sha) in cases {
            let woff = family.font(style).get_encoded_subset(corpus).unwrap();
            assert!(
                woff.starts_with(DATA_URI_PREFIX),
                "{family:?} {style:?} {corpus:?}"
            );
            assert_eq!(
                sha_b64(&woff[DATA_URI_PREFIX.len()..]),
                woff_sha,
                "woff {family:?} {style:?} {corpus:?}"
            );
            let svg = registered_svg_encoded_subset_shared(family.as_str(), style, corpus).unwrap();
            assert!(
                svg.starts_with(WOFF2_DATA_URI_PREFIX),
                "{family:?} {style:?} {corpus:?}: {}",
                &svg[..svg.len().min(40)]
            );
            assert_eq!(
                sha_b64(&svg[WOFF2_DATA_URI_PREFIX.len()..]),
                woff2_sha,
                "woff2 {family:?} {style:?} {corpus:?}"
            );
        }
    }

    fn sha_b64(encoded: &str) -> String {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn precomputed_face_digests_match_the_embedded_fonts() {
        for family in FONT_FAMILIES {
            for style in FONT_STYLES {
                let face = font_face(family.font(style));
                let digest: [u8; 32] = Sha256::digest(face).into();
                assert_eq!(
                    registered_font_face_digest(family.as_str(), style),
                    Some((face.len(), digest)),
                    "{family:?} {style:?}"
                );
            }
        }
        assert_eq!(
            registered_font_face_digest("NoSuchFamily", FontStyle::Regular),
            None
        );
    }
}
