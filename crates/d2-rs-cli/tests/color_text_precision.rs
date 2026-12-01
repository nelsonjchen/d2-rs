// SPDX-License-Identifier: MPL-2.0
use std::io::{Cursor, Write};
use std::process::{Command, Stdio};

#[test]
fn small_scale_colrv1_uses_the_exact_canvas_transform() {
    // Pinned d2raster composes the scene's f64 canvas transform with the
    // COLRv1 glyph transform. At this coverage boundary, rebuilding that
    // transform from the SVG renderer's f32 scale changes gray 82 to 83.
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args([
            "--layout=dagre",
            "--theme=100",
            "--pad=0",
            "--scale=0.25",
            "--stdout-format=png",
            "-",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all("a: 👩‍👩‍👧‍👶 {style.font-size: 100}\n".as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let mut reader = png::Decoder::new(Cursor::new(output.stdout))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((frame.width, frame.height), (258, 88));
    assert_eq!(frame.color_type, png::ColorType::Rgb);
    let offset = (43 * frame.width as usize + 115) * 3;
    assert_eq!(&pixels[offset..offset + 3], &[82, 82, 82]);
}

#[test]
fn default_ignorable_space_glyph_keeps_zero_advance() {
    // Pinned go-text/harfbuzz hideDefaultIgnorables substitutes the font's
    // space glyph for ZWJ while retaining zero advance. The following `s`
    // must therefore start on the same fixed-point pen position.
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(["--layout=dagre", "--stdout-format=png", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all("b.\"\u{200d}s\"\n".as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let mut reader = png::Decoder::new(Cursor::new(output.stdout))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((frame.width, frame.height), (650, 736));
    assert_eq!(frame.color_type, png::ColorType::Rgb);
    let offset = (403 * frame.width as usize + 321) * 3;
    assert_eq!(&pixels[offset..offset + 3], &[211, 214, 228]);
}

#[cfg(target_os = "linux")]
#[test]
fn paged_default_ignorable_uses_system_fallback_after_bundled_fonts() {
    // Pinned d2cli.newFontFallbackOptions chains d2fonts' bundled resolver to
    // SystemFallbackResolver for PDF/PPTX as well as GIF. ZWJ keeps no ink or
    // advance, while Arabic alef must come from the pinned DejaVu Sans face.
    // The Linux amd64 v0.10.1 release captures use the account "nelson" and
    // the numeric release version in PPTX metadata (d2cli/main.go:675–687).
    // PDF CreationDate is wall-clock in that binary, so these PDF digests are
    // the v0.10.1 bytes with CreationDate/ModDate replaced by SOURCE_DATE_EPOCH.
    let fonts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fonts");
    for (source, format, expected) in [
        (
            "e\u{200d}ا\n",
            "pdf",
            "62447ca5afdb810e58ca2e693790f4a312c927d47ead9ebd783fc294f7ff7db0",
        ),
        (
            "e\u{200d}ا\n",
            "pptx",
            "3fd0019a6879d314d1b8466010cecee84c82bd004a1d56b981f2e5bbe5d9aacb",
        ),
        (
            "a -> b: e\u{200d}ا\n",
            "pdf",
            "7a8a7b7b9714c6dfa7639c7fb0b8a6e024c714bf0a846891f25299a3fbecd87e",
        ),
        (
            "a -> b: e\u{200d}ا\n",
            "pptx",
            "ad1e8da56d6aed8cc55e7680301a50edeb53002b1267b1bb350e44f6023d7f7b",
        ),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
            .args([
                "--layout=elk",
                &format!("--stdout-format={format}"),
                "-",
                "-",
            ])
            .env("SOURCE_DATE_EPOCH", "946782245")
            .env("D2RS_SYSTEM_FONT_DIR", &fonts)
            .env("D2RS_TEST_PPTX_CREATOR", "nelson")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(source.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let digest = ring::digest::digest(&ring::digest::SHA256, &output.stdout);
        let actual = digest
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        assert_eq!(actual, expected, "{format}");
    }
}
