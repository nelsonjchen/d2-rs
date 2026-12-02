// SPDX-License-Identifier: MPL-2.0
use d2_rs_lib::config::*;
use serde_json::json;

#[cfg(feature = "oracle-fixtures")]
#[test]
fn original_theme_override_config_precedence() {
    let cases: Vec<serde_json::Value> = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
        "tests/fixtures/library-config-api.json"
    ))
    .unwrap();
    // d2lib/config_test.go in v0.10.0 has both theme precedence calls.
    // The isometric configuration and default tests were removed in #3048.
    assert_eq!(
        cases
            .iter()
            .map(|case| case["test"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "TestApplyConfigsThemeOverridePrecedence/caller_options_win",
            "TestApplyConfigsThemeOverridePrecedence/config_fills_absent_options",
        ]
    );
    for case in cases {
        let req = &case["request"];
        assert_eq!(req["op"], "configs");
        let mut compile: LibraryCompileOptions =
            serde_json::from_value(req["options"].clone()).unwrap();
        let mut render: LibraryRenderOptions =
            serde_json::from_value(req["options"]["Render"].clone()).unwrap();
        let config: Option<LibraryConfig> = serde_json::from_value(req["config"].clone()).unwrap();
        apply_configs(config.as_ref(), &mut compile, &mut render);
        let mut got = serde_json::to_value(compile).unwrap();
        got["Render"] = serde_json::to_value(render).unwrap();
        assert_eq!(got, case["got"], "{}", case["name"]);
    }
}
#[test]
fn explicit_empty_palette_false_and_zero_win_and_own_their_values() {
    let mut source = LibraryConfig {
        sketch: Some(true),
        theme_id: Some(300),
        pad: Some(42),
        theme_overrides: Some([("b1".into(), Some("red".into()))].into()),
        ..Default::default()
    };
    let mut c = LibraryCompileOptions::default();
    let mut r = LibraryRenderOptions {
        sketch: Some(false),
        theme_id: Some(0),
        pad: Some(0),
        theme_overrides: Some(Default::default()),
        ..Default::default()
    };
    let resolved = resolve_config(Some(&source), &mut c, &mut r).unwrap();
    assert_eq!(r.theme_overrides, Some(Default::default()));
    assert_eq!(r.pad, Some(0));
    assert_eq!(r.theme_id, Some(0));
    assert_eq!(resolved.sketch, Some(false));
    source
        .theme_overrides
        .as_mut()
        .unwrap()
        .insert("b1".into(), Some("blue".into()));
    assert_eq!(
        serde_json::to_value(resolved).unwrap()["themeOverrides"]["b1"],
        json!("red")
    );
}
#[test]
fn sketch_controls_the_default_font() {
    let mut c = LibraryCompileOptions::default();
    let mut r = LibraryRenderOptions::default();
    resolve_config(None, &mut c, &mut r).unwrap();
    assert_eq!(c.font_family, None);
    r.sketch = Some(true);
    resolve_config(None, &mut c, &mut r).unwrap();
    assert_eq!(c.font_family.as_deref(), Some("HandDrawn"));
    c.font_family = Some("custom".into());
    resolve_config(None, &mut c, &mut r).unwrap();
    assert_eq!(c.font_family.as_deref(), Some("custom"));
}

#[test]
fn source_progress_and_scale_fill_unset_render_options() {
    let source: LibraryConfig = serde_json::from_value(json!({
        "animateProgress": true,
        "animateProgressColor": "navy",
        "scale": 0.5,
    }))
    .unwrap();
    let mut compile = LibraryCompileOptions::default();
    let mut render: LibraryRenderOptions =
        serde_json::from_value(json!({"AnimateProgressColor": null})).unwrap();
    apply_configs(Some(&source), &mut compile, &mut render);
    assert_eq!(render.animate_progress, Some(true));
    assert_eq!(render.animate_progress_color, "navy");
    assert_eq!(render.scale, Some(0.5));

    render.animate_progress = Some(false);
    render.animate_progress_color = "red".into();
    render.scale = Some(2.0);
    apply_configs(Some(&source), &mut compile, &mut render);
    assert_eq!(render.animate_progress, Some(false));
    assert_eq!(render.animate_progress_color, "red");
    assert_eq!(render.scale, Some(2.0));
}
