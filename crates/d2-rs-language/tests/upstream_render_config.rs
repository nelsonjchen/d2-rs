// SPDX-License-Identifier: MPL-2.0
use d2_rs_core::ast::Shared;
use d2_rs_language::{
    compiler::{DiagramConfig, compile_ir, extract_config_checked},
    parse,
};

fn source_config(source: &str) -> Result<DiagramConfig, Vec<String>> {
    let parsed = parse("test.d2", source.as_bytes(), None);
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compile_ir(Shared::new(parsed.map)).unwrap();
    if !compiler.errors.is_empty() {
        return Err(compiler.errors.iter().map(ToString::to_string).collect());
    }
    Ok(extract_config_checked(&compiler, root).unwrap().unwrap())
}

#[test]
fn animation_timing_resolves_source_variables_before_extraction() {
    // D2 v0.10.0 d2ir/tween_test.go and d2compiler/compile.go.
    let config = source_config(
        "vars: {length: .101s; d2-config: {animate-duration: ${length}; animate-interval: 1m0.05s}}
x: {style.fill: red}
steps: {sample: {x.style.fill: blue}}
scenarios: {other: {y}}",
    )
    .unwrap();
    assert_eq!(config.animate_interval, Some(60_050));
    assert_eq!(config.animate_duration, Some(101));

    let config =
        source_config("vars.d2-config: {animate-duration: 0; animate-interval: -0ms}\nx").unwrap();
    assert_eq!(config.animate_interval, Some(0));
    assert_eq!(config.animate_duration, Some(0));
}

#[test]
fn invalid_animation_timing_reports_the_config_field() {
    for (key, value, message) in [
        ("animate-duration", "10m1ms", "between 0ms and 10m"),
        ("animate-duration", "80ms {child: x}", "between 0ms and 10m"),
        ("animate-interval", "-1ms", "non-negative whole number"),
        ("animate-interval", "1.5ms", "whole milliseconds"),
        ("animate-interval", "0.1ns", "whole milliseconds"),
        ("animate-interval", "9223372036855", "whole milliseconds"),
        ("animate-interval", "+-0ms", "whole milliseconds"),
    ] {
        let source = format!("vars.d2-config.{key}: {value}\nx");
        let errors = source_config(&source).unwrap_err();
        let [error] = &errors[..] else {
            panic!("{source:?}: {errors:?}");
        };
        assert!(error.starts_with("test.d2:1:16:"), "{error}");
        assert!(error.contains(message) && error.contains(key), "{error}");
    }
}

#[test]
fn only_inherited_duration_is_valid_on_a_child_board() {
    let source = "vars.d2-config.animate-duration: 80
steps: {next: {vars.d2-config.animate-duration: 80}}";
    let errors = source_config(source).unwrap_err();
    let [error] = &errors[..] else {
        panic!("{errors:?}")
    };
    assert!(
        error
            .ends_with("\"animate-duration\" can only be set in the diagram's root vars.d2-config")
    );
}

#[test]
fn scale_and_appendix_config_keep_the_source_values() {
    // D2 v0.10.0 d2compiler/render_config_test.go TestRenderConfigValues.
    let config =
        source_config("vars: {zoom: 0.75; d2-config: {scale: ${zoom}; force-appendix: false}}")
            .unwrap();
    assert_eq!(config.scale, Some(0.75));
    assert_eq!(config.force_appendix, Some(false));

    let config = source_config("vars.d2-config.scale: -1").unwrap();
    assert_eq!(config.scale, None);
    assert_eq!(config.force_appendix, None);

    for value in [
        "scale: 0",
        "scale: -2",
        "scale: NaN",
        "scale: +Inf",
        "scale: 1e1000",
        "scale: 2 {subkey: 1}",
        "force-appendix: yes",
        "force-appendix: true {subkey: 1}",
    ] {
        let source = format!("vars: {{d2-config: {{{value}}}}}");
        let key = value.split_once(':').unwrap().0;
        let errors = source_config(&source).unwrap_err();
        let [error] = &errors[..] else {
            panic!("{source:?}: {errors:?}");
        };
        if key == "scale" {
            assert!(
                error.contains("expected a finite positive scale"),
                "{error}"
            );
        } else {
            assert!(
                error.contains("expected a boolean for \"force-appendix\""),
                "{error}"
            );
        }
    }
}

#[test]
fn source_isometric_config_reports_an_unknown_key() {
    // D2 v0.10.0 d2ir/compile.go:511–519, 544–548, 565–567.
    for (source, column, message) in [
        (
            "vars.d2-config.isometric: true\nx",
            16,
            "is not a valid config",
        ),
        (
            "vars: {mode: true; d2-config: {isometric: ${mode}}}\nx",
            32,
            "is not a valid config",
        ),
        (
            "steps: {next: {vars.d2-config.isometric: true; x}}",
            31,
            "is not a valid config",
        ),
        (
            "vars.d2-config.isometric: {mode: true}\nx",
            16,
            "needs a value",
        ),
    ] {
        assert_eq!(
            source_config(source).unwrap_err(),
            [format!("test.d2:1:{column}: \"isometric\" {message}")]
        );
    }

    let config = source_config("vars.d2-config: {sketch: true; center: false}\nx").unwrap();
    let serialized = serde_json::to_value(config).unwrap();
    assert!(serialized.get("isometric").is_none());
}
