// SPDX-License-Identifier: MPL-2.0
//! Glob and overwritten-style source checks. The tables are the pinned
//! d2ir/warn_globs_test.go TestGlobWarnings and
//! d2compiler/warn_overrides_test.go TestOverwrittenStyle contracts.
use d2_rs_core::ast::Shared;
use d2_rs_language::{compiler, parse};

fn warnings(
    path: &str,
    source: &str,
    checks: compiler::SourceCheckOptions,
) -> Result<Vec<compiler::SourceWarning>, Vec<String>> {
    let parsed = parse(path, source.as_bytes(), None);
    assert!(parsed.error.is_none(), "{source}");
    let (compiled, _) = compiler::compile_ir_with_source_checks(
        Shared::new(parsed.map),
        compiler::CompileOptions {
            import_opener: Some(Box::new(|path| {
                let data: &[u8] = match path {
                    "pack.d2" => b"missing*.style.fill: red",
                    "objects.d2" => b"api1",
                    _ => return Err(format!("open {path}: file does not exist")),
                };
                Ok(Box::new(std::io::Cursor::new(data.to_vec())))
            })),
            ..Default::default()
        },
        compiler::CompileLimits::default(),
        None,
        None,
        checks,
    )
    .unwrap();
    if !compiled.errors.is_empty() {
        assert!(compiled.warnings.is_empty(), "{source}");
        return Err(compiled.errors.iter().map(|e| e.message.clone()).collect());
    }
    Ok(compiled.warnings)
}

#[test]
fn glob_warnings_follow_upstream_table() {
    const MISS: &str = "worker\napi*.style.fill: gold";
    const CONTRADICTORY: &str = "api.shape: rectangle\n*: {\n  &shape: rectangle\n  !&shape: rectangle\n  style.fill: gold\n}";
    // (source, unmatched, code, anchor, message part)
    let table: &[(&str, bool, &str, &str, &str)] = &[
        (MISS, false, "", "", ""),
        (
            MISS,
            true,
            "unmatched-glob",
            "api*",
            "\"api*\" did not match any shapes",
        ),
        (
            CONTRADICTORY,
            false,
            "contradictory-glob-filters",
            "!&shape",
            "main.d2:3:3",
        ),
        (
            CONTRADICTORY,
            true,
            "contradictory-glob-filters",
            "!&shape",
            "",
        ),
        (
            "worker\n*: {!&shape: rectangle; &shape: rectangle; style.fill: gold}",
            false,
            "contradictory-glob-filters",
            "&shape: rectangle; style",
            "",
        ),
        (
            "worker\n*: {&shape: rectangle; !&shape: circle; style.fill: gold}",
            true,
            "",
            "",
            "",
        ),
        (
            "worker\n*: {&class: a; &class: b; style.fill: gold}",
            false,
            "",
            "",
            "",
        ),
        (
            "worker\n*: {&label: w*; !&label: w*; style.fill: gold}",
            false,
            "",
            "",
            "",
        ),
        (
            "vars.myshape: rectangle\nworker\n*: {&shape: ${myshape}; !&shape: ${myshape}; style.fill: gold}",
            false,
            "",
            "",
            "",
        ),
        (
            "worker\n*: {&shape: circle; style.fill: gold}\n*: {!&shape: circle; style.fill: red}",
            false,
            "",
            "",
            "",
        ),
        (
            "worker\n*: {&shape: circle; style.fill: gold}",
            true,
            "unmatched-glob",
            "*:",
            "\"*\" did not match any shapes",
        ),
        (
            "worker\n*: {&shape: rectangle; style.fill: gold}",
            true,
            "",
            "",
            "",
        ),
        ("api*.style.fill: gold\napi1", true, "", "", ""),
        (
            "api1.style.fill: gold\napi*.style.fill: gold",
            true,
            "",
            "",
            "",
        ),
        (
            "worker\napi*.style: {fill: gold; stroke: blue}",
            true,
            "unmatched-glob",
            "api*",
            "\"api*\" did not match any shapes",
        ),
        (
            "box.steps.worker\nbox.steps.api*.style.fill: red",
            true,
            "unmatched-glob",
            "box.steps.api*",
            "\"box.steps.api*\" did not match any shapes",
        ),
        (
            "box.worker\nbox.api*.style.fill: gold",
            true,
            "unmatched-glob",
            "box.api*",
            "\"box.api*\" did not match any shapes",
        ),
        (
            "worker\n***: {&shape: circle; !&shape: circle; style.fill: gold}",
            true,
            "contradictory-glob-filters",
            "!&shape",
            "",
        ),
        (
            "worker\n***: {&shape: circle; style.fill: gold}",
            true,
            "",
            "",
            "",
        ),
        (
            "worker\n*: {&shape: circle; !&shape: circle; child}",
            false,
            "contradictory-glob-filters",
            "!&shape",
            "",
        ),
        ("...@pack\nworker", true, "", "", ""),
        ("...@objects\napi*.style.fill: gold", true, "", "", ""),
        (
            "api*.style.fill: gold\n...@objects",
            true,
            "unmatched-glob",
            "api*",
            "\"api*\" did not match any shapes",
        ),
        (
            "vars.color: gold\napi*.style.fill: ${color}",
            true,
            "",
            "",
            "",
        ),
        (
            "worker\nvars.template: {api*.style.fill: gold}",
            true,
            "",
            "",
            "",
        ),
        ("worker\n*: {api*.style.fill: gold}", true, "", "", ""),
        ("worker\napi*.child.style.fill: gold", true, "", "", ""),
        (
            "worker\napi* -> worker: {style.stroke: gold}",
            true,
            "",
            "",
            "",
        ),
        (
            "worker -> api1\n(* -> api*)[*].style.stroke: gold",
            true,
            "",
            "",
            "",
        ),
        (
            "worker -> db\n(* -> api*)[*].style.stroke: gold",
            true,
            "unmatched-glob",
            "(* -> api*)",
            "did not match any connections",
        ),
        (
            "api1\nlayers.x: {worker; api*.style.fill: gold}",
            true,
            "unmatched-glob",
            "api*",
            "\"api*\" did not match any shapes",
        ),
        (
            "worker\nlayers.x.worker\nlayers.x.api*.style.fill: gold",
            true,
            "unmatched-glob",
            "layers.x.api*",
            "\"layers.x.api*\" did not match any shapes",
        ),
    ];
    for &(source, unmatched, code, anchor, message) in table {
        let got = warnings(
            "main.d2",
            source,
            compiler::SourceCheckOptions {
                unmatched_glob: unmatched,
                ..Default::default()
            },
        )
        .unwrap();
        if code.is_empty() {
            assert!(got.is_empty(), "{source}: {got:?}");
            continue;
        }
        assert_eq!(got.len(), 1, "{source}: {got:?}");
        assert_eq!(got[0].code, code, "{source}");
        assert_eq!(got[0].range.path, "main.d2");
        assert_eq!(
            got[0].range.start.byte as usize,
            source.find(anchor).unwrap(),
            "{source}: {got:?}"
        );
        assert!(got[0].message.contains(message), "{source}: {got:?}");
    }
    // An IR failure reports no glob findings.
    assert!(
        warnings(
            "main.d2",
            &format!("{MISS}\nbad: @missing"),
            compiler::SourceCheckOptions {
                unmatched_glob: true,
                ..Default::default()
            }
        )
        .is_err()
    );
}

#[test]
fn overwritten_style_follows_upstream_table() {
    let table: &[(&str, usize)] = &[
        ("a.style.fill: red\na.style.fill: gold", 1),
        ("a: {style: {fill: red; fill: gold}}", 1),
        (
            "a -> b\n(a -> b)[0].style.stroke: red\n(a -> b)[0].style.stroke: gold",
            1,
        ),
        ("a.style.fill: gold\na.style.fill: gold", 0),
        ("a.style.fill: red\nb.style.fill: gold", 0),
        ("a.style.fill: red\nb\na.style.fill: gold", 0),
        ("a.style.fill: red\nscenarios.x: {a.style.fill: gold}", 0),
        ("layers.x: {a.style.fill: red; a.style.fill: gold}", 1),
        (
            "classes.a: {style.fill: red; style.fill: gold}\na.class: a",
            0,
        ),
        ("a\n*: {style.fill: red; style.fill: gold}", 0),
        (
            "*: {&style.fill: red; style.stroke: green}\na.style.fill: red\na.style.fill: gold",
            0,
        ),
        (
            "vars.color: red\na.style.fill: ${color}\na.style.fill: gold",
            0,
        ),
        ("a: {\"style\": {\"fill\": red; \"fill\": gold}}", 0),
        (
            "a -> b: {style.stroke: red}\na -> b: {style.stroke: gold}",
            0,
        ),
        ("(a -> b).style.stroke: red\n(a -> b).style.stroke: blue", 0),
        (
            "box.(a -> b).style.stroke: red\nbox.(a -> b).style.stroke: blue",
            0,
        ),
        (
            "(a -> b -> c).style.stroke: red\n(a -> b -> c).style.stroke: blue",
            0,
        ),
        (
            "a -> b -> c\n(a -> b -> c)[0].style.stroke: red\n(a -> b -> c)[0].style.stroke: blue",
            1,
        ),
        (
            "box.(a -> b)\nbox.(a -> b)[0].style.stroke: red\nbox.(a -> b)[0].style.stroke: blue",
            1,
        ),
        (
            "a -> b\na -> b\n(a -> b)[0].style.stroke: red\n(a -> b)[1].style.stroke: blue",
            0,
        ),
        ("(a -> b): {style.stroke: red; style.stroke: blue}", 1),
        ("(a -> b).style: {stroke: red; stroke: blue}", 1),
        (
            "(a -> b): {style.stroke: red}\n(a -> b).style.stroke: blue",
            0,
        ),
        (
            "(a -> b): {style.stroke: red; style.stroke: blue}\n(a -> b).style.stroke: green",
            1,
        ),
        (
            "(a -> b).style.stroke: red\n(a -> b)[0].style.stroke: blue",
            0,
        ),
        (
            "a.style.fill: red\n(a -> b).style.stroke: blue\na.style.fill: gold",
            0,
        ),
        (
            "a -> b\n(a -> b)[0].style.stroke: red\n(a -> b).style.stroke: blue\n(a -> b)[0].style.stroke: gold",
            0,
        ),
        (
            "(a -> b).target-arrowhead.style.filled: true\n(a -> b).target-arrowhead.style.filled: false",
            0,
        ),
        (
            "a -> b\n(a -> b)[0].target-arrowhead.style.filled: true\n(a -> b)[0].target-arrowhead.style.filled: false",
            1,
        ),
    ];
    for &(source, want) in table {
        for enabled in [false, true] {
            let got = warnings(
                "in.d2",
                source,
                compiler::SourceCheckOptions {
                    overwritten_style: enabled,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(
                got.len(),
                if enabled { want } else { 0 },
                "{source}: {got:?}"
            );
            assert!(
                got.iter()
                    .all(|w| w.code == "overwritten-style" && w.range.path == "in.d2")
            );
        }
    }
}

#[test]
fn overwritten_style_reports_the_earlier_assignment() {
    const SOURCE: &str =
        "(a -> b): {style.stroke: red; style.stroke: blue}\n(a -> b).style.stroke: green";
    let got = warnings(
        "in.d2",
        SOURCE,
        compiler::SourceCheckOptions {
            overwritten_style: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(
        got[0].range.start.byte as usize,
        SOURCE.find("style.stroke: red").unwrap()
    );
    assert_eq!(
        got[0].message,
        "The next assignment at 1:31 replaces red with blue. Remove the earlier assignment."
    );
}

#[test]
fn opt_in_rule_names_match_enable_warning() {
    let mut checks = compiler::SourceCheckOptions::default();
    assert_eq!(
        checks.enable("typo").unwrap_err(),
        "unknown opt-in warning \"typo\" (choose unmatched-glob or overwritten-style)"
    );
    assert_eq!(checks, compiler::SourceCheckOptions::default());
    checks.enable("unmatched-glob").unwrap();
    checks.enable("overwritten-style").unwrap();
    assert!(checks.unmatched_glob && checks.overwritten_style);
}

#[test]
fn ordinary_compiles_do_not_observe_globs() {
    let parsed = parse(
        "main.d2",
        b"worker\n*: {&shape: x; !&shape: x}\napi*.style.fill: gold",
        None,
    );
    let (compiled, _) =
        compiler::compile_ir_with_options(Shared::new(parsed.map), Default::default()).unwrap();
    assert!(compiled.warnings.is_empty(), "{:?}", compiled.warnings);
}
