#!/usr/bin/env python3
"""Replay pinned Go CLI export and private-network environment tests."""
import argparse
import base64
from collections import Counter
import importlib.util
import json
from pathlib import Path
import subprocess
import sys

import references
from references import ROOT

PACKAGE = "d2cli"
HOOKS = ROOT / "tools/cli-mode-scoreboard"
FILES = {"input.d2", "input.svg", "out.svg", "out.html", "out.txt"}
EXPORT_WITNESSES = (
    "upper_png", "upper_pdf", "upper_gif", "upper_pptx", "text_alias",
    "ascii_alias", "empty_stdout", "empty_stdout_text", "empty_stdout_unknown",
    "explicit_mixed_case", "replacement",
)
SUITES = {
    "export": {
        "TestUnsupportedStdoutFormatDoesNotWrite": ("html", "HTML", "unknown"),
        "TestUnknownOutputExtensionUsesSVG": ("out.html", "out.unknown"),
        "TestD2rsOutputSelectionWitnesses": EXPORT_WITNESSES,
    },
    "network": {
        "TestHelpWithPrivateNetworkEnvironment": (),
        "TestPrivateNetworkEnvDefaultRejectsInvalidValue": (),
    },
}


def original_names(suite):
    return Counter(
        f"{test}/{name}" if name else test
        for test, names in SUITES[suite].items()
        for name in names or ("",)
    )


def compare(suite, calls, results):
    names = original_names(suite)
    assert len(calls) == names.total(), "missing/extra original calls"
    assert [c["call"] for c in calls] == list(range(len(calls))), "duplicate/reordered calls"
    assert Counter(c["test"] for c in calls) == names, "changed original subtest inventory"
    for call in calls:
        assert set(call) == {"test", "call", "input", "result"}
        assert set(call["input"]) == {"directory", "args", "env", "canceled", "files"}
        assert set(call["result"]) == {"error", "stdout", "files"}
    rows = []
    complete = len(results) == len(calls)
    for test in SUITES[suite]:
        indices = [i for i, call in enumerate(calls) if call["test"].split("/")[0] == test]
        matches = sum(complete and calls[i]["result"] == results[i] for i in indices)
        rows.append(dict(test=test, calls=len(indices), matched_calls=matches,
                         outcome="match" if matches == len(indices) else "mismatch"))
    return rows


def file_state(directory):
    names = FILES | {p.relative_to(directory).as_posix() for p in directory.rglob("*") if p.is_file()}
    records = {}
    for name in sorted(names):
        path = directory / name
        assert not path.is_symlink(), "unexpected replay symlink"
        records[name] = (dict(data=base64.b64encode(path.read_bytes()).decode(),
                              mode=path.stat().st_mode & 0o777) if path.is_file() else None)
    return records


def worker(suite, runner, request, response):
    results = []
    executable = runner
    if suite == "network":
        # Upstream's help prints argv[0]. Replay with the original program name.
        executable = request.parent / "d2"
        executable.symlink_to(runner)
    work = (request.parent.parent / "work").resolve()
    for i, call in enumerate(json.loads(request.read_text())):
        directory = Path(call["directory"])
        assert directory.is_dir() and directory.resolve().is_relative_to(work)
        assert not call["canceled"]
        for path in directory.rglob("*"):
            assert not path.is_symlink(), "replay cannot write through an alias"
            if path.is_file():
                path.unlink()
        for name, record in call["files"].items():
            if record is not None:
                path = directory / name
                assert path.resolve().is_relative_to(directory.resolve()), "invalid replay path"
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(base64.b64decode(record["data"], validate=True))
                path.chmod(record["mode"])
        environment = dict(item.split("=", 1) for item in call["env"])
        stdout = request.parent / f"{i:03d}.stdout"
        stderr = request.parent / f"{i:03d}.stderr"
        with stdout.open("wb") as out, stderr.open("wb") as err:
            process = subprocess.run([str(executable), *call["args"]], cwd=directory,
                                     env=environment, stdout=out, stderr=err, timeout=120)
        assert (process.returncode != 0) == stderr.read_bytes().startswith(b"err:"), "unexpected native exit/terminal error"
        results.append(dict(error=stderr.read_text() if process.returncode else "",
                            stdout=base64.b64encode(stdout.read_bytes()).decode(),
                            files=file_state(directory)))
    response.write_text(json.dumps(results) + "\n")


def instrument(suite, text):
    run = "Run:    Run,"
    if suite == "export":
        replacements = {
            'imageCLI(t, t.TempDir(), "a -> b", "--stdout-format="+format, "-")':
                'imageCLI(t, d2rsModeDir(t), "a -> b", "--stdout-format="+format, "-")',
            'dir := t.TempDir()\n\t\t\tif _, err := imageCLI(t, dir, "a -> b", name)':
                'dir := d2rsModeDir(t)\n\t\t\tif _, err := imageCLI(t, dir, "a -> b", name)',
            run: "Run: func(ctx context.Context, ms *xmain.State) error { return d2rsModeRun(t, ctx, ms, dir, append([]string{input}, args...)) },",
        }
    else:
        replacements = {
            run: 'Run: func(ctx context.Context, ms *xmain.State) error { return d2rsModeRun(t, ctx, ms, d2rsModeDir(t), []string{"--help"}) },',
            "privateNetworkEnvDefault(&xmain.State{Env:": "d2rsNetworkDefault(t, &xmain.State{Env:",
        }
    for old, new in replacements.items():
        assert text.count(old) == 1, f"pinned {suite} instrumentation anchor changed: {old}"
        text = text.replace(old, new)
    return text


def captured_paths(capture):
    return sorted((capture / "calls").glob("*.json")) + [capture / "go.jsonl"]


def capture_hashes(capture):
    return {p.relative_to(capture).as_posix(): references.digest(p) for p in captured_paths(capture)}


def main():
    if len(sys.argv) > 1 and sys.argv[1] == "--worker":
        suite, runner, request, response = sys.argv[2:]
        worker(suite, Path(runner), Path(request), Path(response))
        return 0

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rust", required=True, type=Path)
    parser.add_argument("--capture", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--reuse", action="store_true")
    parser.add_argument("--suite", choices=SUITES, default="export")
    args = parser.parse_args()
    suite = args.suite
    source = references.verify_source()
    capture = args.capture.resolve()
    runner = args.rust.resolve()
    runner_sha256 = references.digest(runner)
    source_path = source / PACKAGE / ("export_test.go" if suite == "export" else "help_test.go")
    hook = HOOKS / "hook_test.go"
    extra = HOOKS / f"{suite}_hook_test.go"
    bindings = dict(
        source_commit=references.SOURCE_COMMIT, package=PACKAGE, suite=suite,
        host=references.host_name(), go_toolchain=references.MANIFEST["d2"]["go_toolchain"],
        hook_sha256=references.digest(hook), extra_hook_sha256=references.digest(extra),
        sources={source_path.relative_to(source).as_posix(): references.digest(source_path)},
        version_profile=dict(go_ldflags=references.VERSION_LDFLAGS, rust="raw stdout, errors and file bytes"),
    )
    spec = importlib.util.spec_from_file_location("cli", ROOT / "scripts/cli-scoreboard.py")
    cli = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(cli)
    success = {"exit": 0, "failure": None}
    env = dict(references.release_go_env(), TMPDIR=str(capture / "tmp"), D2RS_MODE_CAPTURE=str(capture))
    manifest_path = capture / "manifest.json"
    if not args.reuse:
        capture.mkdir(exist_ok=False)
        for name in ("calls", "tmp", "overlay"):
            (capture / name).mkdir()
        modified = capture / "overlay" / source_path.name
        modified.write_text(instrument(suite, source_path.read_text()))
        overlay = capture / "overlay.json"
        overlay.write_text(json.dumps({"Replace": {
            str(source_path): str(modified),
            str(source / PACKAGE / "d2rs_cli_mode_test.go"): str(hook),
            str(source / PACKAGE / "d2rs_cli_mode_extra_test.go"): str(extra),
        }}))
        tests = "|".join(SUITES[suite])
        go = cli.bounded_run(
            ["go", "test", f"-overlay={overlay}", *references.RELEASE_BUILD_FLAGS,
             "-run", f"^({tests})$", "-json", "-count=1", "-parallel=1", f"./{PACKAGE}"],
            env, capture, capture / "go.jsonl", 600, cwd=source,
        )
        assert go == success, go
        assertions = cli.events(capture / "go.jsonl")
        assert all(assertions.get(t) == "pass" for t in SUITES[suite]), assertions
        manifest_path.write_text(json.dumps(dict(bindings, go=go, original_assertions=assertions,
                                                 captured_sha256=capture_hashes(capture)), indent=2) + "\n")
    manifest = json.loads(manifest_path.read_text())
    assert all(manifest[k] == v for k, v in bindings.items()), "changed source/hook"
    assert manifest["go"] == success
    assert capture_hashes(capture) == manifest["captured_sha256"], "changed capture bytes/inventory"
    calls = [json.loads(p.read_text()) for p in captured_paths(capture) if p.suffix == ".json"]
    compare(suite, calls, [])
    assert all(manifest["original_assertions"].get(c["test"]) == "pass" for c in calls)
    replay = capture / ("replay-" + args.output.stem)
    replay.mkdir(exist_ok=False)
    request, response = replay / "input.json", replay / "output.json"
    request.write_text(json.dumps([c["input"] for c in calls]) + "\n")
    command = [sys.executable, str(Path(__file__).resolve()), "--worker", suite,
               str(runner), str(request), str(response)]
    native = cli.bounded_run(command, env, replay, replay / "native.log", 600,
                             extra_directories=(capture / "work",), cwd=ROOT)
    results = json.loads(response.read_text()) if native == success and response.is_file() else []
    assert references.digest(runner) == runner_sha256, "runner changed"
    rows = compare(suite, calls, results)
    report = dict(bindings, runner=str(runner), runner_sha256=runner_sha256,
                  capture=str(capture), replay=str(replay), rows=rows, calls=calls,
                  results=results, native=native, original_assertions=manifest["original_assertions"],
                  controls=dict(total_bytes=1 << 30, file_bytes=128 << 20,
                                minimum_free_bytes=20 << 30, deadline_seconds=600),
                  projection="Original Go assertions and CLI inputs. Exact stdout, errors, file bytes and modes.")
    args.output.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(rows, indent=2))
    return int(any(r["outcome"] != "match" for r in rows))


if __name__ == "__main__":
    raise SystemExit(main())
