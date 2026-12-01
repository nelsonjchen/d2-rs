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
            ["7889566eebf9aa6a85bcc075272a29aead4dadba19c3ba4deacb6535684a7d84"; 3],
        ),
        (
            "regular",
            "plain",
            true,
            [
                "a818c328ffc4573e2b159021b6d479c6d0b6a51f68079cf7275a2729a4b4bc00",
                "11430cddd3a564100e51e84d004240f658d5f42c647de3a13f10bffef1c3b9cf",
                "02182830c20288afa000991a67a128060e8aa0225c25d91067306ac496071d48",
            ],
        ),
        (
            "bold",
            "bold",
            false,
            ["47b234991ee6fc7ad707d0c553671b179de0190935fe7a186ed6124ceb2ff87e"; 3],
        ),
        (
            "bold",
            "bold",
            true,
            [
                "59b2adb1d99dcf52992b8ea1a9605741cadf06cfa530a4473468cb44466f34d5",
                "aec131086cb7e7ffc3fa2cd0a7cd1cc5e01271154cd55d9ec8ade4846973b626",
                "001713ed1085d50cd849c0ba88d7cfcf6be568085d5d62b503fa7632f8edee7d",
            ],
        ),
        (
            "italic",
            "italic",
            false,
            ["e51103c7c694d110726b2f1ba6ad337e66ecd2d5222ceca8c9740299faf66772"; 3],
        ),
        (
            "italic",
            "italic",
            true,
            [
                "0293e439f849671846cc0d0d8da4c433d5fc38e6e4056800486bd33816387712",
                "e093602b257f57ef895a8b3c98f68f25ede416c36f53febe48e09fffa98b7575",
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
                "79c11682e5bc18d9c9a93922265a517ddc82277c87e8ba58a893b5bfe74442bc",
                "b7092cee021ab7433f802d7fa33883a68ba627ac803364e07d7e039c5f15c73d",
                "07ba18ce0eb9707f2824b3b3633eddcfbf218680f89fdc116cccf299e67e1ac2",
            ],
        ),
        (
            "regular",
            true,
            [
                "4398a7c8ebcbb080c90e67e32ea0e48bbd014c9e795afe4ab1553ca04cea142e",
                "3cec805d928670c82913c3424552dfb4d08bdf89d479262bba81c5b04846637c",
                "1eee90878aababbc855843747f382f65d1de0945c9f5baa74674d51ad68428e9",
            ],
        ),
        (
            "bold",
            false,
            [
                "439d45b00bc216a89e3bc44c2ba4f9409323c7825904fcecb6f363440479e7ae",
                "d1c8dd39ae7022901f89d5cf5b143930caad03629e4c5802842ec7c04e4a6d77",
                "5238351ccb2f2a6ff9ed1d1c0dd70b41382edb4c9201222ae5f4e802c26e49c1",
            ],
        ),
        (
            "bold",
            true,
            [
                "cf32a986d9308bb3b2cd38dee54788741c7132de4e7486c38aaed048aa0353be",
                "48c71134b2d31045dedccab9421ae6f8aef0d28dc8e2a283de400422939d6dff",
                "dacc070e055ec524209f7e33528df2157c25e063321420538a75217734acf89d",
            ],
        ),
        (
            "italic",
            false,
            [
                "044db3486e263c5efc071bf9578435abba8655cd1d6b6811e1be011e6f2edb77",
                "c14d0a40ba1b41adde0e10a46ffea83feaaac206581952b19f8fc425a1b50acd",
                "c83bca33d1f0c4d600e77b54890d4ca46bc358d4f005798aabf07df53f265413",
            ],
        ),
        (
            "italic",
            true,
            [
                "e98f0aa6a33f207e12e084472cb3b9a5b914c05562653ad6a2e015181aefcdc3",
                "3f84c7c68388963e6193f3cbf3b7f1edc297fd631c6f9717589111aa3ddf7002",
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
                "eb950bdde11d1fa3626fae4c3c6d1b1263587292ad960f42fcf818aefa593306",
                "fd70843cb898da777291ba24116b5259939972c556b2578e1171b814713a7568",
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
            ["8ef5360908001448b0b9c6ed3a8a49229788c3f0137097a106e073e088b7021e"; 3],
        ),
        (
            "regular",
            true,
            ["78cc9c36e5492428b7fa6bae40c8626cee8913f8f563c1b129ba8c2231431e62"; 3],
        ),
        (
            "bold",
            false,
            ["fc1adac202f60c9d485e2619cf3ae5eb5e75c4d30dab0e5edb47854e0740a504"; 3],
        ),
        (
            "bold",
            true,
            ["cae0d69e0abc46e6552bc49bee7061833daf316a269c02ee07656376335ae389"; 3],
        ),
        (
            "italic",
            false,
            ["6d940905f1968d4f344732b3bdf81cada105400f25d8130c3a537867f79795be"; 3],
        ),
        (
            "italic",
            true,
            ["a71648e5e51e37f8d6d5cf37f6ab0bd7df405e052be2d370db8be7eda9d66119"; 3],
        ),
        (
            "semibold",
            false,
            ["079d09ad79bcab236407ceb95f6fe3ecbbe857704feb851d172b4eca0f521d93"; 3],
        ),
        (
            "semibold",
            true,
            ["90c13af62b785bb8ba6dd4dad94b4b55578bf33351217e29d111672810f7b8eb"; 3],
        ),
        (
            "mono",
            false,
            ["db1785c941940d6ecdd5ede8f7ebd7119418b93c64436fcae50a02c02953ed2e"; 3],
        ),
        (
            "mono",
            true,
            ["9b27315d165c86acfea42afb2204332d579ba7b23c3d3fc9d96e28a8d453fcdb"; 3],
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
