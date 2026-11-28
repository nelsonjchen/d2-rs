// SPDX-License-Identifier: MPL-2.0
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn sketch_custom_family_uses_source_sans_for_unsupplied_styles() {
    // Pinned d2cli.loadFonts registers a primary family for any proportional
    // override. d2fonts.AddFontFamily supplies SourceSansPro for missing
    // styles, and d2lib.applyDefaults must then leave that family in place.
    // These canvas dimensions are from the pinned Go CLI with its bundled
    // SourceCodePro-Regular.ttf supplied as the override (d2graph.SetDimensions).
    let font = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../d2-rs-text/assets/SourceCodePro-Regular.ttf");
    for engine in ["dagre", "elk", "tala"] {
        for (role, width) in [
            ("regular", "436"),
            ("italic", "436"),
            ("bold", "467"),
            ("semibold", "436"),
            // A mono override leaves the proportional family unspecified,
            // so Go still selects HandDrawn for the shape label.
            ("mono", "464"),
        ] {
            for configured_sketch in [false, true] {
                let mut command = Command::new(env!("CARGO_BIN_EXE_d2-rs"));
                command.args([
                    &format!("--layout={engine}"),
                    &format!("--font-{role}={}", font.display()),
                ]);
                if !configured_sketch {
                    command.arg("--sketch");
                }
                let mut child = command
                    .args(["-", "-"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                let source = if configured_sketch {
                    "vars: {d2-config: {sketch: true}}\na: Custom font measurement\n"
                } else {
                    "a: Custom font measurement\n"
                };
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
                let svg = String::from_utf8(output.stdout).unwrap();
                let document = roxmltree::Document::parse(&svg).unwrap();
                assert_eq!(
                    document.root_element().attribute("viewBox"),
                    Some(format!("0 0 {width} 268").as_str()),
                    "{engine}/{role}/configured-sketch={configured_sketch}"
                );
            }
        }
    }
}

#[test]
fn custom_font_roles_keep_their_face_bytes_in_png() {
    // Pinned d2cli.loadFonts -> d2fonts.AddFontFamily retains each supplied
    // TTF, filling absent styles with SourceSansPro. d2scenebuild builder.font
    // selects that exact asset even if --font-bold receives a regular face.
    // Complete PNG digests below are from the released v0.10.0 Go CLI with this shipped
    // SourceCodePro face; the test needs neither Go nor regenerated fixtures.
    let font = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../d2-rs-text/assets/SourceCodePro-Regular.ttf");
    for (role, style, sketch, expected) in [
        (
            "regular",
            "plain",
            false,
            ["ca10e843b9147ab3075387d1e5ddffcff96b9b1e136805c29e24f9558775268a"; 3],
        ),
        (
            "regular",
            "plain",
            true,
            [
                "02182830c20288afa000991a67a128060e8aa0225c25d91067306ac496071d48",
                "953e018d619fd89315306058e4c3b8a1a5206291657ce7afda8bb96a436084b9",
                "02182830c20288afa000991a67a128060e8aa0225c25d91067306ac496071d48",
            ],
        ),
        (
            "bold",
            "bold",
            false,
            ["3ae3b3642b1b5d565d463a15fc16a34c40160919639663bc81f0d07ba69da132"; 3],
        ),
        (
            "bold",
            "bold",
            true,
            [
                "001713ed1085d50cd849c0ba88d7cfcf6be568085d5d62b503fa7632f8edee7d",
                "5726c634422daafa0eaa20eb203cc8d334787acc3fc6b50179f243145d63c92c",
                "001713ed1085d50cd849c0ba88d7cfcf6be568085d5d62b503fa7632f8edee7d",
            ],
        ),
        (
            "italic",
            "italic",
            false,
            ["3a52626e5dda29641a579d9e59d478bcd5f34d5236b5af5e7630c58494ccd8fd"; 3],
        ),
        (
            "italic",
            "italic",
            true,
            [
                "0dbbe8f29a581480828248b90c55ca389fcc1c51edb9cf6a7a9274871c127514",
                "87f8266de7b64b96a19a485478a49effbd69260794540b91474d152ff4c7ba1a",
                "0dbbe8f29a581480828248b90c55ca389fcc1c51edb9cf6a7a9274871c127514",
            ],
        ),
        (
            "regular",
            "italic",
            false,
            ["3a52626e5dda29641a579d9e59d478bcd5f34d5236b5af5e7630c58494ccd8fd"; 3],
        ),
        (
            "regular",
            "italic",
            true,
            [
                "0dbbe8f29a581480828248b90c55ca389fcc1c51edb9cf6a7a9274871c127514",
                "87f8266de7b64b96a19a485478a49effbd69260794540b91474d152ff4c7ba1a",
                "0dbbe8f29a581480828248b90c55ca389fcc1c51edb9cf6a7a9274871c127514",
            ],
        ),
        (
            "semibold",
            "bold",
            false,
            ["ca10e843b9147ab3075387d1e5ddffcff96b9b1e136805c29e24f9558775268a"; 3],
        ),
        (
            "semibold",
            "bold",
            true,
            [
                "02182830c20288afa000991a67a128060e8aa0225c25d91067306ac496071d48",
                "953e018d619fd89315306058e4c3b8a1a5206291657ce7afda8bb96a436084b9",
                "02182830c20288afa000991a67a128060e8aa0225c25d91067306ac496071d48",
            ],
        ),
    ] {
        for (engine, expected) in ["dagre", "elk", "tala"].into_iter().zip(expected) {
            let mut command = Command::new(env!("CARGO_BIN_EXE_d2-rs"));
            command.args([
                &format!("--layout={engine}"),
                &format!("--font-{role}={}", font.display()),
                "--stdout-format=png",
            ]);
            if sketch {
                command.arg("--sketch");
            }
            let mut child = command
                .args(["-", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let source = if style == "plain" {
                "a: Custom font measurement\n".to_owned()
            } else {
                format!("a: Custom font measurement {{style.{style}: true}}\n")
            };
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
            assert_eq!(actual, expected, "{engine}/{role}/{style}/sketch={sketch}");
        }
    }
}

#[test]
fn custom_primary_fonts_also_shape_appendix_text_and_numbers() {
    // Pinned d2scenebuild/appendix.go buildNumberedAppendixIcon and
    // buildAppendix use builder.font with the default family role. These
    // complete PNG digests come from the v0.10.0 Go CLI using the shipped regular
    // SourceCodePro face, including when supplied as the bold/italic role.
    let font = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../d2-rs-text/assets/SourceCodePro-Regular.ttf");
    for (role, sketch, expected) in [
        (
            "regular",
            false,
            [
                "07ba18ce0eb9707f2824b3b3633eddcfbf218680f89fdc116cccf299e67e1ac2",
                "d23270773b7eee27ffca11824a4e7ea366bc498518cc325eaa7774d430603c75",
                "07ba18ce0eb9707f2824b3b3633eddcfbf218680f89fdc116cccf299e67e1ac2",
            ],
        ),
        (
            "regular",
            true,
            [
                "1eee90878aababbc855843747f382f65d1de0945c9f5baa74674d51ad68428e9",
                "0dcd69882b0e76ec131cc5a503f97471acff350885a4579da436e4516d86d2e6",
                "1eee90878aababbc855843747f382f65d1de0945c9f5baa74674d51ad68428e9",
            ],
        ),
        (
            "bold",
            false,
            [
                "5238351ccb2f2a6ff9ed1d1c0dd70b41382edb4c9201222ae5f4e802c26e49c1",
                "d55dfccc16e7d2fdb8b71065c336ff9c58034fb130b664becca4b00f6a495fb2",
                "5238351ccb2f2a6ff9ed1d1c0dd70b41382edb4c9201222ae5f4e802c26e49c1",
            ],
        ),
        (
            "bold",
            true,
            [
                "dacc070e055ec524209f7e33528df2157c25e063321420538a75217734acf89d",
                "6954cf11775daa1cfa8247012e140d6a4d8e2f8ba7d731e136bbb741873cd357",
                "dacc070e055ec524209f7e33528df2157c25e063321420538a75217734acf89d",
            ],
        ),
        (
            "italic",
            false,
            [
                "c83bca33d1f0c4d600e77b54890d4ca46bc358d4f005798aabf07df53f265413",
                "b64f332695c92ddf7becf2b40ce76dafe19b078965adee66d1af12b4adff8cc3",
                "c83bca33d1f0c4d600e77b54890d4ca46bc358d4f005798aabf07df53f265413",
            ],
        ),
        (
            "italic",
            true,
            [
                "a9400663a4efd60a18bd3be35640b107b4a21631a2c9b6d22b30556e10a0772c",
                "e3343e74bff25b228403f8ef4c51214caba5b61df6be6a6e5698ae3cae9dec51",
                "a9400663a4efd60a18bd3be35640b107b4a21631a2c9b6d22b30556e10a0772c",
            ],
        ),
        (
            "mono",
            false,
            [
                "c83bca33d1f0c4d600e77b54890d4ca46bc358d4f005798aabf07df53f265413",
                "b64f332695c92ddf7becf2b40ce76dafe19b078965adee66d1af12b4adff8cc3",
                "c83bca33d1f0c4d600e77b54890d4ca46bc358d4f005798aabf07df53f265413",
            ],
        ),
        (
            "mono",
            true,
            [
                "5d75a4af6167a109c0b4ef69aa64cf3d373319ed5cbbde2a7aa710941e0439a3",
                "fe9774d2f483d51a7ab84fa0d9b8ea999c1abbedf559646898f9c662b2554c32",
                "5d75a4af6167a109c0b4ef69aa64cf3d373319ed5cbbde2a7aa710941e0439a3",
            ],
        ),
    ] {
        for (engine, expected) in ["dagre", "elk", "tala"].into_iter().zip(expected) {
            let mut command = Command::new(env!("CARGO_BIN_EXE_d2-rs"));
            command.args([
                &format!("--layout={engine}"),
                &format!("--font-{role}={}", font.display()),
                "--stdout-format=png",
            ]);
            if sketch {
                command.arg("--sketch");
            }
            let mut child = command
                .args(["-", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"a: A label {link: https://example.com}\n")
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
            assert_eq!(actual, expected, "{engine}/{role}/sketch={sketch}");
        }
    }
}

#[test]
fn custom_markdown_faces_measure_native_primitive_advances() {
    // Pinned d2scenebuild/markdown.go markdownFontFamilies and LayoutMarkdown
    // use the configured faces for the ruler as well as the painted glyphs.
    // Complete PNG digests were captured from the v0.10.0 Go CLI with
    // the shipped SourceCodePro regular face in each CLI role.
    let font = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../d2-rs-text/assets/SourceCodePro-Regular.ttf");
    for (role, sketch, expected) in [
        (
            "regular",
            false,
            ["78cc9c36e5492428b7fa6bae40c8626cee8913f8f563c1b129ba8c2231431e62"; 3],
        ),
        (
            "regular",
            true,
            ["78cc9c36e5492428b7fa6bae40c8626cee8913f8f563c1b129ba8c2231431e62"; 3],
        ),
        (
            "bold",
            false,
            ["cae0d69e0abc46e6552bc49bee7061833daf316a269c02ee07656376335ae389"; 3],
        ),
        (
            "bold",
            true,
            ["cae0d69e0abc46e6552bc49bee7061833daf316a269c02ee07656376335ae389"; 3],
        ),
        (
            "italic",
            false,
            ["a71648e5e51e37f8d6d5cf37f6ab0bd7df405e052be2d370db8be7eda9d66119"; 3],
        ),
        (
            "italic",
            true,
            ["a71648e5e51e37f8d6d5cf37f6ab0bd7df405e052be2d370db8be7eda9d66119"; 3],
        ),
        (
            "semibold",
            false,
            ["90c13af62b785bb8ba6dd4dad94b4b55578bf33351217e29d111672810f7b8eb"; 3],
        ),
        (
            "semibold",
            true,
            ["90c13af62b785bb8ba6dd4dad94b4b55578bf33351217e29d111672810f7b8eb"; 3],
        ),
        (
            "mono",
            false,
            ["65650d9ce91059b46b435f496a570810d8f339842fb592dfe5afa251a4d5d7c1"; 3],
        ),
        (
            "mono",
            true,
            ["8843029b61c0332e913bdc5adf73745c2ff7f22d9973a07a477912c711b25a87"; 3],
        ),
    ] {
        for (engine, expected) in ["dagre", "elk", "tala"].into_iter().zip(expected) {
            let mut command = Command::new(env!("CARGO_BIN_EXE_d2-rs"));
            command.args([
                &format!("--layout={engine}"),
                &format!("--font-{role}={}", font.display()),
                "--stdout-format=png",
            ]);
            if sketch {
                command.arg("--sketch");
            }
            let mut child = command
                .args(["-", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"a: |md\n  # Heading\n  plain **bold** *italic* `code`\n|\n")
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
            assert_eq!(actual, expected, "{engine}/{role}/sketch={sketch}");
        }
    }
}
