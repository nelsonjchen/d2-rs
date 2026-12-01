#!/usr/bin/env python3
"""Score d2-rs on the upstream D2 e2e corpus.

Cases are dumped by tools/patches/d2-e2e-case-dump.patch from the last
upstream release with the e2etests package. Render with pad 0, no bundling,
TALA seed 1, and each case's original engine schedule. Compare complete
output bytes against the current release CLI by default. Two tiers are
scored per board:

* target: the `d2-<hash>` SVG class, which is D2's hash of the target diagram
  (shapes, connections, root and config). Equal hashes mean equal target JSON.
* svg: exact bytes of every output file. Historical golden mode compares the
  primary SVG after the XML tag, version stamp and trailing newline treatment
  that the checked-in goldens need.

Missing output, crashes and timeouts are failures, never skips. Cases with
injected measured texts cannot be driven through the CLI, and the CLI writes no
file for an empty diagram; both are reported as inapplicable, never passing.
"""

from __future__ import annotations

import argparse
import collections
import concurrent.futures
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

import references

ROOT = Path(__file__).resolve().parents[1]
UPSTREAM = references.E2E_CORPUS_CHECKOUT
HASH = re.compile(r'class="d2-([0-9]+) d2-svg"')
# d2animate.Wrap names every frame's keyframes after the master hash (the
# recursive HashID of the whole board tree); per-board classes are SVG-tier.
ANIMATED_HASH = re.compile(r'd2Transition-d2-([0-9]+)-0\b')
ANIMATION_ATTRIBUTE = re.compile(r'\bdata-d2-animation="d2-([0-9]+)"')


def target_hash(svg: str, animated: bool) -> str | None:
    match = (ANIMATION_ATTRIBUTE.search(svg) or ANIMATED_HASH.search(svg)) if animated else HASH.search(svg)
    return match.group(1) if match else None


def is_animated(svg: str) -> bool:
    svg = svg.lstrip()
    if svg.startswith("<?xml"):
        svg = svg.partition("?>")[2].lstrip()
    return svg.startswith("<svg") and ' d2Version="' in svg.split(">", 1)[0]


def normalize(svg: str) -> str:
    svg = svg.replace('<?xml version="1.0" encoding="utf-8"?>', "", 1)
    svg = re.sub(r'data-d2-version="[^"]*"', 'data-d2-version=""', svg)
    svg = re.sub(r'd2Version="[^"]*"', 'd2Version=""', svg, count=1)
    return svg.rstrip("\n")


RUST_ENV: dict[str, str] = {}


def run_case(binary: Path, case: dict, engine: str, timeout: int, go: Path | None = None) -> dict:
    row = run_binary(binary, case, engine, timeout, RUST_ENV)
    if go is not None and not row["outcome"].startswith(("inapplicable", "no-golden")):
        go_row = run_binary(go, case, engine, timeout)
        row["go_outcome"] = go_row["outcome"]
        if "hash" in row and "hash" in go_row:
            row["rust_go_target_match"] = row["hash"] == go_row["hash"]
        if "svg_sha256" in row and "svg_sha256" in go_row:
            row["go_svg_sha256"] = go_row["svg_sha256"]
            row["rust_go_svg_match"] = row["svg_sha256"] == go_row["svg_sha256"]
    return row


def expected_case(case: dict, engine: str) -> tuple[Path, str]:
    name = case["name"]
    expected_svg = UPSTREAM / "e2etests/testdata" / name / engine / "sketch.exp.svg"
    error = case["expErr"] or (case["talaLayoutError"] if engine == "tala" else "")
    feature_error = {"dagre": case["dagreFeatureError"], "elk": case["elkFeatureError"]}.get(engine, "")
    return expected_svg, error or feature_error


def command(binary: Path, case: dict, engine: str, timeout: int, animated: bool,
            source: Path, output: Path) -> list[str]:
    args = [str(binary), "--pad=0", "--bundle=false", "--no-xml-tag", "--omit-version=false",
            "--tala-seeds=1", f"--layout={engine}", f"--timeout={timeout}"]
    if case["themeID"] is not None:
        args.append(f"--theme={case['themeID']}")
    if animated:
        args.append("--animate-interval=1000")
    return [*args, str(source), str(output)]


def run_binary(binary: Path, case: dict, engine: str, timeout: int, env: dict[str, str] | None = None) -> dict:
    expected_svg, expected_error = expected_case(case, engine)
    row: dict = {"name": case["name"], "engine": engine}
    if case["hasMtexts"]:
        row["outcome"] = "inapplicable-measured-texts"
        return row
    if not expected_error and not expected_svg.is_file():
        row["outcome"] = "no-golden"
        return row
    expected = normalize(expected_svg.read_text(encoding="utf-8")) if expected_svg.is_file() else ""
    with tempfile.TemporaryDirectory(prefix="d2rs-e2e-") as scratch:
        source = Path(scratch) / "input.d2"
        output = Path(scratch) / "output.svg"
        # Write bytes as given: text mode would turn \n into \r\n on Windows.
        source.write_text(case["script"], encoding="utf-8", newline="")
        try:
            process = subprocess.run(command(binary, case, engine, timeout, is_animated(expected), source, output),
                                     capture_output=True, timeout=timeout + 15, check=False,
                                     env={**os.environ, **(env or {})})
        except subprocess.TimeoutExpired:
            row["outcome"] = "timeout"
            return row
        stderr = process.stderr.decode(errors="replace")
        if expected_error:
            row["expected_error"] = expected_error
            if process.returncode != 0 and expected_error in stderr:
                row["outcome"] = "error-match"
            else:
                row["outcome"] = "error-mismatch"
                row["stderr"] = stderr[-1500:]
            return row
        if process.returncode == 0 and not output.exists() and not case["script"].strip():
            # The CLI writes nothing for an empty diagram; e2e renders a board.
            row["outcome"] = "inapplicable-empty-cli-output"
            return row
        if process.returncode != 0 or not output.is_file() or output.stat().st_size == 0:
            row["outcome"] = "rust-failed"
            row["exit"] = process.returncode
            row["stderr"] = stderr[-1500:]
            return row
        svg = output.read_bytes()
        row["svg_sha256"] = hashlib.sha256(svg).hexdigest()
        actual = normalize(svg.decode("utf-8", errors="replace"))
    animated = is_animated(expected)
    expected_hash = target_hash(expected, animated)
    actual_hash = target_hash(actual, animated)
    if actual_hash:
        row["hash"] = actual_hash
    row["target_match"] = bool(expected_hash and actual_hash and expected_hash == actual_hash)
    row["svg_match"] = actual == expected
    row["outcome"] = "svg-match" if row["svg_match"] else ("target-match" if row["target_match"] else "target-mismatch")
    return row


def capture_release_run(binary: Path, case: dict, engine: str, timeout: int, animated: bool,
                        source: Path, output: Path, env: dict[str, str]) -> dict:
    output.parent.mkdir()
    try:
        process = subprocess.run(command(binary, case, engine, timeout, animated, source, output),
                                 capture_output=True, timeout=timeout + 15, check=False,
                                 env={**os.environ, **env})
    except subprocess.TimeoutExpired:
        return {"status": "timeout"}
    paths = [p for p in sorted(output.parent.rglob("*")) if p.is_file()]
    files = {p.relative_to(output.parent).as_posix(): references.digest(p) for p in paths}
    if process.returncode:
        return {"status": "error", "exit": process.returncode, "files": files,
                "stderr": process.stderr.decode(errors="replace")}
    if not files and not case["script"].strip():
        return {"status": "empty"}
    primary = output if output.is_file() else output.with_suffix("") / "index.svg"
    if not primary.is_file() or any(p.stat().st_size == 0 for p in paths):
        return {"status": "incomplete", "files": files}
    svg = primary.read_text(encoding="utf-8", errors="replace")
    return {"status": "svg", "files": files, "hash": target_hash(svg, animated),
            "svg_sha256": files[primary.relative_to(output.parent).as_posix()]}


def run_release_case(binary: Path, go: Path, case: dict, engine: str, timeout: int) -> dict:
    row = {"name": case["name"], "engine": engine}
    if case["hasMtexts"]:
        return {**row, "outcome": "inapplicable-measured-texts"}
    golden, expected_error = expected_case(case, engine)
    # Historical goldens supply the original animation flag, never the current result.
    animated = golden.is_file() and is_animated(golden.read_text(encoding="utf-8"))
    if not golden.is_file() and not expected_error:
        return {**row, "outcome": "no-golden"}
    with tempfile.TemporaryDirectory(prefix="d2rs-e2e-") as scratch:
        source = Path(scratch) / "input.d2"
        source.write_text(case["script"], encoding="utf-8", newline="")
        output = Path(scratch) / "render" / "output.svg"
        oracle = capture_release_run(go, case, engine, timeout, animated, source, output, {})
        shutil.rmtree(output.parent)
        actual = capture_release_run(binary, case, engine, timeout, animated, source, output, RUST_ENV)
    row.update(go_outcome=oracle["status"], rust_capture=actual, go_capture=oracle)
    if oracle["status"] == "empty":
        row["outcome"] = "inapplicable-empty-cli-output" if actual["status"] == "empty" else "empty-output-mismatch"
    elif expected_error and oracle["status"] == "error" and not oracle["files"] and expected_error in oracle["stderr"]:
        matched = (actual["status"] == "error" and actual["exit"] == oracle["exit"]
                   and not actual["files"] and expected_error in actual["stderr"])
        row.update(outcome="error-match" if matched else "error-mismatch", expected_error=expected_error)
    elif oracle["status"] != "svg":
        row["outcome"] = "oracle-failed"
    elif actual["status"] != "svg":
        row["outcome"] = "timeout" if actual["status"] == "timeout" else "rust-failed"
    else:
        target_match = bool(actual["hash"] and actual["hash"] == oracle["hash"])
        svg_match = actual["files"] == oracle["files"]
        row.update(hash=actual["hash"], svg_sha256=actual["svg_sha256"], go_svg_sha256=oracle["svg_sha256"],
                   target_match=target_match, svg_match=svg_match,
                   rust_go_target_match=target_match, rust_go_svg_match=svg_match,
                   outcome="svg-match" if svg_match else ("target-match" if target_match else "target-mismatch"))
    return row


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--cases", type=Path, default=references.E2E_CASES)
    parser.add_argument("--rust", type=Path, default=ROOT / "target/diagnostic/d2-rs")
    parser.add_argument("--output", type=Path, default=references.REFERENCE / f"scoreboard-master-{references.SOURCE_COMMIT[:8]}/e2e-report.json")
    parser.add_argument("--go", type=Path, help="Go CLI to use (defaults to the pinned release build in release mode)")
    parser.add_argument("--historical-goldens", action="store_true", help="score against the historical checked-in goldens")
    parser.add_argument("--d2svg", action="store_true", help="render SVG through the d2svg port (D2_RS_SVG_RENDERER=d2svg)")
    parser.add_argument("--engines", default="dagre,elk,tala")
    parser.add_argument("--filter", default="")
    parser.add_argument("--jobs", type=int, default=8)
    parser.add_argument("--timeout", type=int, default=60)
    args = parser.parse_args()
    release_mode = references.E2E_CORPUS is not None and not args.historical_goldens
    if release_mode:
        go = (args.go or references.GO_ORACLE).resolve()
        if not go.is_file():
            parser.error(f"Go release oracle missing: {go}")
        if args.go is None and references.digest(go) != references.MANIFEST["releases"][references.host_name()]["binary_sha256"]:
            parser.error(f"Go release oracle checksum mismatch: {go}")
    if args.d2svg:
        RUST_ENV["D2_RS_SVG_RENDERER"] = "d2svg"
    cases = [json.loads(path.read_text(encoding="utf-8")) for path in sorted(args.cases.glob("*.json"))]
    if not cases:
        parser.error(f"no dumped cases in {args.cases}")
    engines = args.engines.split(",")
    jobs = []
    for case in cases:
        if args.filter and not re.search(args.filter, case["name"]):
            continue
        for engine in ["dagre"] if case["justDagre"] or case["hasMtexts"] else ["dagre", "elk", "tala"]:
            if engine in engines:
                jobs.append((case, engine))
    def score(job: tuple[dict, str]) -> dict:
        case, engine = job
        if release_mode:
            return run_release_case(args.rust.resolve(), go, case, engine, args.timeout)
        return run_case(args.rust, case, engine, args.timeout, args.go)

    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        rows = list(pool.map(score, jobs))
    summary: dict = collections.defaultdict(collections.Counter)
    for row in rows:
        summary[row["engine"]][row["outcome"]] += 1
        summary["all"][row["outcome"]] += 1
        if "go_outcome" in row:
            summary["go-" + row["engine"]][row["go_outcome"]] += 1
    report = {"rust": str(args.rust), "cases": len(cases), "boards": len(rows),
              "comparison": "release" if release_mode else "historical-goldens",
              **({"go": str(go), "go_sha256": references.digest(go),
                  "source_commit": references.SOURCE_COMMIT,
                  "corpus_commit": references.E2E_CORPUS["commit"]} if release_mode else {}),
              "summary": {k: dict(v) for k, v in summary.items()}, "rows": rows}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8")
    for engine, counts in report["summary"].items():
        print(engine, dict(sorted(counts.items())))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
