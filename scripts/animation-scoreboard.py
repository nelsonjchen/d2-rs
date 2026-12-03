#!/usr/bin/env python3
"""Compare animation and video exports with the published Go D2 release."""

import argparse
import ast
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
import difflib
import hashlib
import importlib
import json
import os
from pathlib import Path
import random
import re
import shutil
import signal
import subprocess
import tempfile
import xml.etree.ElementTree as ET

import references

cli = importlib.import_module("differential-scoreboard")
e2e = importlib.import_module("e2e-scoreboard")
FORMATS = ("svg", "gif", "mp4", "webm")
SVG_TREE_MANIFEST = "output/.d2-board-output-manifest-v1.json"
ANIMATION = re.compile(
    r"\b(?:layers|scenarios|steps)\s*[:.]|\b(?:animated|annotat(?:e|ion)|"
    r"animate-(?:interval|duration|layer-duration|progress))\s*:",
    re.IGNORECASE,
)
ANIMATION_FLAGS = ("--animate-", "--format=gif", "--format=mp4", "--format=webm")
LOG_CLOCK = re.compile(r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d(?:\.\d+)? ", re.M)
GO_CASE = re.compile(r'(?m)^\s*name:\s*"([^"]+)",\s*$')
GO_WRITE = re.compile(
    r'\bwriteFile\(t, dir, "([^"]+\.d2)", (\x60[^\x60]*\x60|"(?:[^"\\]|\\.)*")\s*\)'
)
GO_SOURCE = re.compile(r"\b(?:source|script|input|inputD2)\s*(?::?=|:)\s*\x60([^\x60]*)\x60")
GO_ANIMATION_FLAGS = re.compile(r'"(--(?:animate-[\w-]+|pad|scale|layout|theme)=[^"\\]+)"')


@dataclass
class Board:
    name: str
    source: str
    options: tuple[str, ...] = ()
    fixtures: dict[str, str] = field(default_factory=dict)
    source_name: str = "input.d2"


def cli_test_boards():
    # The pinned release removed e2etests-cli. Replay its authored animation
    # inputs from the same historical pin as the e2e case dump.
    historical = references.E2E_CORPUS_CHECKOUT / "e2etests-cli"
    for path in sorted(historical.rglob("*.d2")):
        source = path.read_text(encoding="utf-8")
        if ANIMATION.search(source):
            yield Board(f"historical-cli/{path.relative_to(historical)}", source,
                        source_name=path.name)
    for path in sorted(historical.glob("*_test.go")):
        cases = GO_CASE.split(path.read_text(encoding="utf-8"))
        for name, body in zip(cases[1::2], cases[2::2]):
            options = tuple(dict.fromkeys(GO_ANIMATION_FLAGS.findall(body)))
            files = {
                file: literal[1:-1] if literal.startswith("\x60") else ast.literal_eval(literal)
                for file, literal in GO_WRITE.findall(body)
            }
            prefix = f"historical-cli/{path.name}/{name}"
            for file, source in files.items():
                if ANIMATION.search(source) or any(flag.startswith("--animate-") for flag in options):
                    fixtures = {name: data for name, data in files.items() if name != file}
                    yield Board(f"{prefix}/{file}", source, options, fixtures, file)
            for i, source in enumerate(GO_SOURCE.findall(body), start=1):
                if ANIMATION.search(source):
                    yield Board(f"{prefix}/source:{i}", source, options)

    # The current CLI package also places animation input in local Go
    # variables, in addition to the script: literals in the differential.
    for path in sorted((references.SOURCE_CHECKOUT / "d2cli").glob("*_test.go")):
        for match in GO_SOURCE.finditer(path.read_text(encoding="utf-8")):
            if ANIMATION.search(match[1]):
                yield Board(f"upstream-cli/{path.name}/{match.start()}", match[1])


def boards(seed, cap):
    cases = sorted(references.E2E_CASES.glob("*.json"))
    if not cases:
        raise ValueError(f"no dumped e2e cases in {references.E2E_CASES}")
    for path in cases:
        case = json.loads(path.read_text(encoding="utf-8"))
        for engine in ("dagre",) if case["justDagre"] or case["hasMtexts"] else ("dagre", "elk", "tala"):
            golden, _ = e2e.expected_case(case, engine)
            animated = golden.is_file() and e2e.is_animated(golden.read_text(encoding="utf-8"))
            if not animated and not ANIMATION.search(case["script"]):
                continue
            options = [f"--layout={engine}", "--pad=0", "--no-xml-tag"]
            if case["themeID"] is not None:
                options.append(f"--theme={case['themeID']}")
            if animated:
                options.append("--animate-interval=1000")
            yield Board(f"e2e/{case['name']}/{engine}", case["script"], tuple(options))

    corpus = list(cli.inputs())
    for name, source in corpus:
        if ANIMATION.search(source):
            yield Board(f"cli/{name}", source)
    rng = random.Random(seed)
    rng.shuffle(corpus)
    jobs = cli.sampled_render_jobs(corpus, rng, random.Random(seed ^ 0xD2), cap)
    for name, source, mutation, options, *extra in jobs + cli.fixed_jobs():
        if ANIMATION.search(source) or any(flag.startswith(ANIMATION_FLAGS) for flag in options):
            flags = tuple(
                flag for flag in options
                if flag not in ("--png", "--stdout") and not flag.startswith("--format=")
            )
            yield Board(f"cli-matrix/{name}/{mutation}", source, flags, extra[0] if extra else {})
    yield from cli_test_boards()


def run(command, timeout, **kwargs):
    # D2 can spawn FFmpeg. Kill the process group on timeout so orphaned
    # encoders do not occupy workers or keep output pipes open.
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          start_new_session=True, **kwargs) as process:
        try:
            stdout, stderr = process.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.communicate()
            raise
        return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)


def inspect_movie(path, fmt, ffmpeg, ffprobe, timeout):
    if fmt == "gif":
        with path.open("rb") as stream:
            header = stream.read(6)
            stream.seek(-1, os.SEEK_END)
            if header not in (b"GIF87a", b"GIF89a") or stream.read() != b";":
                raise ValueError("incomplete GIF")
    probe = run([ffprobe, "-v", "error", "-select_streams", "v:0", "-show_streams",
                 "-show_packets", "-show_entries",
                 "stream=codec_name,width,height,pix_fmt,color_range,color_space,color_transfer,"
                 "color_primaries,sample_aspect_ratio,time_base,duration:packet=pts,duration",
                 "-of", "json", str(path)], timeout)
    decoded = run([ffmpeg, "-nostdin", "-v", "error", "-xerror", "-threads", "1",
                   "-copyts", "-i", str(path), "-map", "0:v:0", "-threads", "1",
                   "-fps_mode", "passthrough", "-enc_time_base", "-1", "-f", "framehash", "-"],
                  timeout)
    for process in (probe, decoded):
        if process.returncode or process.stderr:
            raise ValueError(process.stderr.decode(errors="replace").strip() or "video decode failed")
    metadata = json.loads(probe.stdout)
    streams = metadata.get("streams", [])
    timings = metadata.get("packets", [])
    hashes = [line.rsplit(b",", 1)[-1].strip() for line in decoded.stdout.splitlines()
              if line.strip() and not line.startswith(b"#")]
    if len(streams) != 1 or not timings or len(hashes) != len(timings):
        raise ValueError(f"incomplete movie: {len(streams)} streams, {len(timings)} packets, {len(hashes)} frames")
    return streams[0], timings, hashes


def validate_rootless_svg_tree(output, entries, files):
    manifest_path = output / SVG_TREE_MANIFEST
    tree = manifest_path.parent
    for path in entries:
        if (not path.is_relative_to(tree) or path.is_symlink()
                or not (path.is_file() or path.is_dir())):
            raise ValueError(f"unexpected SVG tree entry: {path.relative_to(output).as_posix()}")

    # Go publishes a manifest even when every board is folder-only.
    # Check the complete output tree before allowing the root image to be absent.
    expected_files = []
    for name, digest in sorted(files.items()):
        if name == SVG_TREE_MANIFEST:
            continue
        if not name.endswith(".svg"):
            raise ValueError(f"unexpected SVG tree file: {name}")
        expected_files.append({"path": (output / name).relative_to(tree).as_posix(),
                               "sha256": digest})
    expected = {
        "format": "d2-board-output",
        "version": 1,
        "files": expected_files,
        "directories": sorted(path.relative_to(tree).as_posix() for path in entries
                              if path != tree and path.is_dir()),
    }
    if json.loads(manifest_path.read_bytes()) != expected:
        raise ValueError("SVG tree does not match its output manifest")


def capture(binary, board, fmt, directory, args):
    directory.mkdir()
    source = directory / board.source_name
    source.parent.mkdir(parents=True, exist_ok=True)
    source.write_text(board.source, encoding="utf-8", newline="")
    for name, contents in board.fixtures.items():
        fixture = directory / name
        fixture.parent.mkdir(parents=True, exist_ok=True)
        fixture.write_text(contents, encoding="utf-8", newline="")
    output = directory / "render"
    output.mkdir()
    primary = output / f"output.{fmt}"
    try:
        process = run([str(binary), "--bundle=false", "--tala-seeds=1", *board.options,
                       str(source.relative_to(directory)), str(primary.relative_to(directory))], args.timeout,
                      cwd=directory, env={**os.environ, "NO_COLOR": "1", "GOMAXPROCS": "2"})
    except subprocess.TimeoutExpired:
        return {"status": "timeout"}, output, {}
    entries = sorted(output.rglob("*"))
    files = {path.relative_to(output).as_posix(): references.digest(path)
             for path in entries if path.is_file()}
    result = {"status": "error", "exit": process.returncode, "files": files}
    stderr = process.stderr.decode(errors="replace")
    media = {}
    try:
        for name in files:
            path = output / name
            if path.suffix == ".svg":
                cli.validate_output(path, path.read_bytes(), ".svg")
            elif path.suffix == "." + fmt and fmt != "svg":
                media[name] = inspect_movie(path, fmt, args.ffmpeg, args.ffprobe, args.timeout)
            elif path.suffix == ".json":
                json.loads(path.read_bytes())
            else:
                raise ValueError(f"unexpected output: {name}")
        if process.returncode == 0:
            if primary.is_file() or (fmt == "svg" and "output/index.svg" in files):
                result["status"] = "rendered"
            elif fmt == "svg" and SVG_TREE_MANIFEST in files:
                validate_rootless_svg_tree(output, entries, files)
                result["status"] = "svg-tree"
            elif fmt == "svg" and not entries and not board.source.strip():
                # The Go CLI returns success without writing an empty SVG timeline.
                result["status"] = "empty"
            else:
                raise ValueError("missing primary output")
        elif process.returncode < 0 or "panic:" in stderr:
            result["status"] = "crash"
        if process.returncode:
            result["stderr"] = LOG_CLOCK.sub("", cli.DURATION.sub(" in T", stderr)).replace(
                str(directory), "DIR")
    except (OSError, ValueError, ET.ParseError, subprocess.TimeoutExpired) as error:
        result.update(status="invalid-output", detail=str(error))
    return result, output, media


def movie_difference(expected, actual):
    if expected.keys() != actual.keys():
        return "output inventory", None
    for name, (stream, timings, hashes) in expected.items():
        other_stream, other_timings, other_hashes = actual[name]
        for key in sorted(stream.keys() | other_stream.keys()):
            if stream.get(key) != other_stream.get(key):
                return f"video {key}", [stream.get(key), other_stream.get(key)]
        if len(hashes) != len(other_hashes):
            return "video frame count", [len(hashes), len(other_hashes)]
        for i, (left, right) in enumerate(zip(timings, other_timings)):
            if left != right:
                return "video frame timing", [i, left, right]
        for i, (left, right) in enumerate(zip(hashes, other_hashes)):
            if left != right:
                return "video pixels", i
    return None, None


def first_svg_difference(go_dir, rust_dir, files):
    for name in files:
        if name.endswith(".svg"):
            go = (go_dir / name).read_text(encoding="utf-8").splitlines()
            rust = (rust_dir / name).read_text(encoding="utf-8").splitlines()
            for item in difflib.unified_diff(go, rust, n=0):
                if (item.startswith("-") and not item.startswith("---")
                        or item.startswith("+") and not item.startswith("+++")):
                    return {name: item[:300]}
    return None


def compare(board, fmt, args):
    row = {"board": board.name, "format": fmt, "options": board.options,
           "source_sha256": hashlib.sha256(board.source.encode()).hexdigest()}
    with tempfile.TemporaryDirectory(prefix="d2-animation-") as temp:
        directory = Path(temp) / "run"
        go, go_dir, go_media = capture(args.go, board, fmt, directory, args)
        # Keep the same relative and absolute input paths for both CLIs.
        stored = Path(temp) / "go"
        go_dir.rename(stored)
        shutil.rmtree(directory)
        rust, rust_dir, rust_media = capture(args.rust, board, fmt, directory, args)
        row.update(go=go, rust=rust)
        if go["status"] == rust["status"] == "error" and go == rust:
            return dict(row, outcome="error-match")
        if go["status"] == rust["status"] == "empty":
            return dict(row, outcome="inapplicable-empty-cli-output")
        if go["status"] != rust["status"] or go["status"] not in ("rendered", "svg-tree"):
            return dict(row, outcome=f"{go['status']} vs {rust['status']}")
        if go["files"] == rust["files"]:
            return dict(row, outcome="svg-tree-match" if go["status"] == "svg-tree" else "byte-match")
        if go["files"].keys() != rust["files"].keys():
            return dict(row, outcome="output inventory")
        if fmt == "svg":
            differing = [name for name, digest in go["files"].items() if rust["files"][name] != digest]
            return dict(row, outcome="svg bytes", first_difference=first_svg_difference(stored, rust_dir, differing))
        if fmt == "gif":
            return dict(row, outcome="gif bytes", decoded_difference=movie_difference(go_media, rust_media))

        kind, detail = movie_difference(go_media, rust_media)
        if kind is not None:
            return dict(row, outcome=kind, first_difference=detail)

        # A decoded match is acceptable only if a second Go export proves
        # the container bytes vary while the pictures and timings stay fixed.
        shutil.rmtree(directory)
        repeated, _, repeated_media = capture(args.go, board, fmt, directory, args)
        if (repeated["status"] == "rendered" and repeated["files"] != go["files"]
                and repeated_media == go_media):
            return dict(row, outcome="decoded-match", go_repeat=repeated["files"])
        return dict(row, outcome="video bytes", go_repeat=repeated)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--go", type=Path, default=references.GO_ORACLE)
    parser.add_argument("--rust", type=Path, default=references.ROOT / "target/release/d2-rs")
    parser.add_argument("--output", type=Path, default=references.REPORTS / "animation.json")
    parser.add_argument("--seed", type=int, default=20261101)
    parser.add_argument("--cap", type=int, default=128, help="sample size for CLI matrix mutations")
    parser.add_argument("--filter", default="", help="select board names by regex")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--timeout", type=int, default=120)
    args = parser.parse_args()
    if min(args.cap, args.jobs, args.timeout) < 1:
        parser.error("cap, jobs and timeout must be positive")
    args.go, args.rust = args.go.resolve(), args.rust.resolve()
    args.ffmpeg, args.ffprobe = shutil.which("ffmpeg"), shutil.which("ffprobe")
    if not args.ffmpeg or not args.ffprobe:
        parser.error("FFmpeg and FFprobe must be on PATH")
    if references.digest(args.go) != references.MANIFEST["releases"][references.host_name()]["binary_sha256"]:
        parser.error("Go oracle must match the published host release")
    references.verify_source()
    selected = [board for board in boards(args.seed, args.cap) if re.search(args.filter, board.name)]
    if not selected:
        parser.error("no animation boards selected")
    jobs = [(board, fmt) for board in selected for fmt in FORMATS]
    print(f"Scoring {len(selected)} animation boards in {len(FORMATS)} formats", flush=True)
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        rows = []
        for row in pool.map(lambda job: compare(*job, args), jobs):
            rows.append(row)
            if len(rows) % 20 == 0:
                print(f"{len(rows)}/{len(jobs)} scored", flush=True)
    summary = {fmt: Counter(row["outcome"] for row in rows if row["format"] == fmt) for fmt in FORMATS}
    report = {
        "go": str(args.go), "go_sha256": references.digest(args.go),
        "rust": str(args.rust), "rust_sha256": references.digest(args.rust),
        "ffmpeg": subprocess.check_output([args.ffmpeg, "-version"], text=True).splitlines()[0],
        "host": references.host_name(), "source_commit": references.SOURCE_COMMIT,
        "corpus_commit": references.E2E_CORPUS["commit"], "seed": args.seed, "cap": args.cap,
        "summary": summary, "rows": rows,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(summary, indent=2))
    accepted = {"byte-match", "decoded-match", "error-match", "svg-tree-match",
                "inapplicable-empty-cli-output"}
    return int(any(row["outcome"] not in accepted for row in rows))


if __name__ == "__main__":
    raise SystemExit(main())
