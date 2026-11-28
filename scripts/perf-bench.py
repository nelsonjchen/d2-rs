#!/usr/bin/env python3
"""Compare d2-rs and the pinned Go D2 oracle on wall time, CPU and peak RSS.

Inputs are e2e case sources from references.E2E_CASES, picked by size so the
corpus is fixed: the largest N cases plus a spread of smaller ones, and
exports covering SVG, PNG, GIF, PDF, PPTX, text and every engine. Each
(case, engine, implementation) runs --repeat times; medians are reported.
Outputs are compared byte for byte, so a speed-up can never hide a parity
change: non-PDF Go repeats must agree with each other and with every Rust
repeat. A non-PDF Go-vs-Go disagreement is resolved only by the seedable-map
oracle (--go-mapseed, default the --go path plus -mapseed; untimed runs under
--mapseed-seeds, default 1-16): every Rust repeat equal to a seeded Go output
is mapseed-match (or known-mapseed), Rust equal to none is
go-nondeterministic-no-rust-match, and a missing oracle is
mapseed-oracle-missing; only mapseed-match and known-mapseed pass. A Rust PDF
must equal one observed Go PDF after masking only the CreationDate/ModDate
digits (Go's PDF resource order follows map iteration). If the timed samples
miss Rust's PDF, use the same untimed map-seed check.
Writes a JSON report and prints a per-engine summary with outcome counts.

usage: perf-bench.py --rust <d2-rs> --output <report.json> [--cases 12]
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import resource
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import mapseed
import references

ENGINES = ("dagre", "elk", "tala")
REMOTE_ICON = re.compile(r"^[^#\n]*\bicon\s*:\s*\"?https?://", re.M)
EXPORT_CASES = (
    ("real_world/fulcro_rad", "elk", "svg"),
    ("real_world/fulcro_rad", "elk", "png"),
    ("stable/arrowhead_scaling", "dagre", "svg"),
    ("stable/dense", "tala", "svg"),
    ("regression/ampersand-escape", "dagre", "svg"),
    ("patterns/paper", "dagre", "svg"),
    ("stable/us_map", "dagre", "png"),
    ("stable/grid_animated", "dagre", "svg"),
    ("stable/grid_animated", "elk", "svg"),
    ("stable/grid_animated", "tala", "svg"),
    ("regression/grid_oom", "dagre", "svg"),
    ("stable/grid_animated", "dagre", "gif"),
    ("stable/complex-layers", "elk", "gif"),
    # Go PDFs iterate unsorted resource maps, including single-board files.
    # Compare each Rust sample with the complete captured Go variants below.
    # Keep PDF gates single-board to bound resource counts; GIF and PPTX
    # retain the multi-board coverage above and below.
    ("stable/dense", "dagre", "pdf"),
    ("real_world/fulcro_rad", "elk", "pdf"),
    ("stable/grid_animated", "dagre", "pptx"),
    ("stable/complex-layers", "elk", "pptx"),
    ("unicode/emojis", "dagre", "svg"),
    ("unicode/emojis", "dagre", "gif"),
    ("sanity/basic", "dagre", "txt"),
)


def pick_cases(count):
    cases = []
    for path in sorted(references.E2E_CASES.glob("*.json")):
        case = json.loads(path.read_text())
        script = case.get("script") or ""
        # Remote icons are fetched for measurement: that times the network,
        # not d2, and sandboxed lanes have no network at all.
        if script.strip() and not REMOTE_ICON.search(script):
            cases.append((len(script), case["name"], script))
    cases.sort()
    largest = cases[-(count // 2):]
    step = max(1, (len(cases) - len(largest)) // max(1, count - len(largest)))
    spread = cases[: len(cases) - len(largest): step][: count - len(largest)]
    return spread + largest


def benchmark_jobs(count):
    for size, name, script in pick_cases(count):
        for engine in ENGINES:
            yield size, name, script, engine, "svg", ()
    for name, engine, fmt in EXPORT_CASES:
        path = references.E2E_CASES / (name.replace("/", "__") + ".json")
        script = json.loads(path.read_text())["script"]
        extra = ("--animate-interval=125",) if fmt == "gif" else ()
        yield len(script), name, script, engine, fmt, extra


def run(binary, engine, source, out, extra=()):
    # Isolate getrusage per invocation: RUSAGE_CHILDREN's maximum RSS is a
    # high-water mark, so measuring all binaries in this process is incorrect.
    # /usr/bin/time -l also requires sysctl privileges unavailable in managed
    # macOS sandboxes. The worker needs only wait4's ordinary child usage.
    out.unlink(missing_ok=True)
    # Multi-board exports write to the extensionless output directory. A
    # rejected later invocation must not inherit a previous passing tree.
    board_output = out.with_suffix("")
    if board_output.is_dir():
        shutil.rmtree(board_output)
    result = subprocess.run(
        [sys.executable, str(Path(__file__).resolve()), "--measure-child",
         str(binary.resolve()), f"--layout={engine}", *extra, str(source), str(out)],
        capture_output=True, text=True, timeout=610, check=False,
    )
    if result.returncode:
        raise RuntimeError(result.stderr)
    return tuple(json.loads(result.stdout))


def output_bytes(path):
    """Ignore only PDF clock digits, retaining every other byte and offset.

    Mirrors the date masking in the CLI's PDF contract. Keep each
    field's length so PDF cross-reference offsets remain part of the check.
    """
    data = path.read_bytes()
    if path.suffix.lower() == ".pdf":
        data = re.sub(rb"(/(?:CreationDate|ModDate) \(D:)([^)]*)(\))",
                      lambda m: m[1] + re.sub(rb"[0-9]", b"0", m[2]) + m[3], data)
    return data


def output_inventory(directory):
    """Hash every board and manifest; a successful empty output cannot pass."""
    inventory = {}
    total = 0
    for path in sorted(directory.rglob("*")):
        if not path.is_file():
            continue
        size = path.stat().st_size
        total += size
        if not size or size > 128 << 20 or total > 1 << 30:
            raise ValueError(f"empty output or capture budget exceeded: {path}")
        inventory[path.relative_to(directory).as_posix()] = hashlib.sha256(output_bytes(path)).hexdigest()
    return inventory


def _variants(outputs):
    """Distinct outputs in first-seen order (inventories are unhashable dicts)."""
    seen = []
    for output in outputs:
        if output not in seen:
            seen.append(output)
    return seen


def _complete(sample):
    exits, outputs = sample["sample_exits"], sample["output_hashes"]
    return bool(exits and len(outputs) == len(exits)
                and all(code == 0 for code in exits) and all(outputs))


def compare_samples(fmt, go, rust, resample=None, oracle=None, seeds=mapseed.DEFAULT_SEEDS, known=False):
    """Classify every captured Go and Rust repeat of one job.

    A nonzero exit or incomplete output yields "go-failed" or "rust-failed".
    Complete outputs yield "match", "mismatch", or a mapseed classification
    with the sampled seeds and any failures.
    resample(seed) captures the seeded oracle's output; oracle is the
    mapseed.Oracle it runs. Multi-file outputs compare as complete inventories.

    Non-PDF formats: every Go repeat must equal every other Go repeat and
    every Rust repeat; a Rust output equal only to a stock Go repeat never
    resolves a Go disagreement. PDF only: pinned lib/pdf leaves fpdf
    catalogSort disabled, so resource order follows Go map iteration and
    varies between Go runs; each Rust repeat must equal one observed Go
    repeat, compared after output_bytes masks the CreationDate/ModDate digits.
    If the timed samples miss Rust's PDF, try the same comparison with
    untimed seeded captures.
    """
    go_variants = _variants(go["output_hashes"])
    result = {"outcome": "match", "go_variants": len(go_variants)}
    if not _complete(go):
        return {**result, "outcome": "go-failed"}
    if not _complete(rust):
        return {**result, "outcome": "rust-failed"}
    rust_outputs = rust["output_hashes"]
    if (fmt == "pdf" or len(go_variants) == 1) and all(output in go_variants for output in rust_outputs):
        return result
    if (fmt == "pdf" and resample is not None) or (fmt != "pdf" and len(go_variants) > 1):
        resolution = mapseed.resolve(go["output_hashes"], rust_outputs,
                                     resample or (lambda seed: None), oracle, seeds, known,
                                     usable=lambda output: bool(output))
        return {"outcome": resolution.classification, "go_variants": resolution.go_variants,
                "mapseed": resolution.record()}
    return {**result, "outcome": "mismatch"}


def seeded_inventory(oracle, engine, source, directory, fmt, extra, seed):
    """One untimed seeded-oracle run: its complete output inventory, or None."""
    if directory.exists():
        shutil.rmtree(directory)
    directory.mkdir(parents=True)
    out = directory / f"out.{fmt}"
    try:
        result = subprocess.run([str(Path(oracle).resolve()), f"--layout={engine}", *extra, str(source), str(out)],
                                capture_output=True, timeout=610, check=False,
                                env={**os.environ, mapseed.ENV: str(seed)})
        return output_inventory(directory) if result.returncode == 0 else None
    except (subprocess.TimeoutExpired, ValueError):
        return None


def mapseed_oracle(go, path=None):
    """The seeded oracle paired with go: it must reproduce go on a tiny input."""
    def probe(binary):
        with tempfile.TemporaryDirectory(prefix="perf-mapseed-probe-") as tmp:
            source = Path(tmp) / "input.d2"
            source.write_text("a -> b\n")
            directory = Path(tmp) / "out"
            directory.mkdir()
            out = directory / "out.svg"
            code = subprocess.run([str(Path(binary).resolve()), "--layout=dagre", str(source), str(out)],
                                  capture_output=True, timeout=120, check=False).returncode
            return code, output_inventory(directory) if code == 0 else None
    return mapseed.Oracle(path or mapseed.default_oracle(go), go, probe)


def measure_child(command):
    start = time.perf_counter()
    # A stderr pipe lets communicate wait for EOF. With both streams sent to
    # DEVNULL, Popen.wait(timeout) polls and rounds short timings up to 50 ms.
    result = subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=600, check=False)
    wall = time.perf_counter() - start
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    rss = usage.ru_maxrss if sys.platform == "darwin" else usage.ru_maxrss * 1024
    print(json.dumps([result.returncode, wall, usage.ru_utime + usage.ru_stime, rss]))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rust", type=Path, required=True)
    parser.add_argument("--go", type=Path, default=references.GO_ORACLE)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--cases", type=int, default=12)
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--warmup", type=int, default=1)
    mapseed.add_arguments(parser)
    args = parser.parse_args()
    oracle = mapseed_oracle(args.go, args.go_mapseed)
    registry = mapseed.Registry(args.mapseed_registry)
    recorded = []
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        for size, name, script, engine, fmt, extra in benchmark_jobs(args.cases):
            source = tmp / "input.d2"
            source.write_text(script)
            row = {"case": name, "bytes": size, "engine": engine, "format": fmt, "extra": list(extra)}
            impls = (("go", args.go), ("rust", args.rust))
            samples = {impl: [] for impl, _ in impls}
            hashes = {impl: [] for impl, _ in impls}
            # Interleave implementations per repeat (after one untimed
            # warm-up each) so host noise lands on both sides alike.
            for index in range(args.warmup + args.repeat):
                for impl, binary in impls:
                    directory = tmp / impl
                    if directory.exists():
                        shutil.rmtree(directory)
                    directory.mkdir()
                    # Use the same basename for complete multi-board exports.
                    out = directory / f"out.{fmt}"
                    sample = run(binary, engine, source, out, extra)
                    inventory = output_inventory(directory)
                    if index < args.warmup:
                        continue
                    samples[impl].append(sample)
                    hashes[impl].append(inventory)
            for impl, _ in impls:
                row[impl] = {
                    "exit": samples[impl][-1][0],
                    "sample_exits": [sample[0] for sample in samples[impl]],
                    "output_hashes": hashes[impl],
                    "wall": statistics.median(s[1] for s in samples[impl]),
                    "cpu": statistics.median(s[2] for s in samples[impl]),
                    "rss": statistics.median(s[3] for s in samples[impl]),
                }
            arguments = [f"--layout={engine}", *extra, fmt]
            known = registry.known(mapseed.identity(script, arguments))
            row.update(compare_samples(
                fmt, row["go"], row["rust"],
                lambda seed: seeded_inventory(oracle.path, engine, source, tmp / "go-mapseed", fmt, extra, seed),
                oracle, args.mapseed_seeds, known))
            row["identical"] = row["outcome"] in mapseed.PASSING
            if row.get("mapseed", {}).get("go_variants", 1) > 1:
                recorded.append((mapseed.identity(script, arguments), script, arguments,
                                 f"perf-bench.py {name} {engine} {fmt}",
                                 mapseed.Resolution(row["outcome"], row["mapseed"]["mapseed_seeds"],
                                                    row["mapseed"]["go_variants"])))
            rows.append(row)
            print(f"completed {len(rows)}: {engine}/{fmt} {name}", flush=True)
    summary = {}
    for engine in ENGINES:
        engine_rows = [r for r in rows if r["engine"] == engine]
        sel = [r for r in engine_rows if r["go"]["exit"] == 0]
        if not sel:
            continue
        ratio = lambda key, selected=sel: statistics.median(r["rust"][key] / max(r["go"][key], 1e-3) for r in selected)
        # The median hides a bimodal split (Go pays ~25 ms runtime startup on
        # small boards; large boards are compute-bound), so also report the
        # geometric mean and the summed time.
        geomean = lambda key, selected=sel: statistics.geometric_mean(r["rust"][key] / max(r["go"][key], 1e-3) for r in selected)
        total = lambda key, selected=sel: sum(r["rust"][key] for r in selected) / max(sum(r["go"][key] for r in selected), 1e-3)
        summary[engine] = {
            "cases": len(sel),
            "wall_ratio": round(ratio("wall"), 2),
            "cpu_ratio": round(ratio("cpu"), 2),
            "rss_ratio": round(ratio("rss"), 2),
            "wall_geomean": round(geomean("wall"), 2),
            "wall_total_ratio": round(total("wall"), 2),
            "cpu_total_ratio": round(total("cpu"), 2),
            "identical": sum(r["identical"] for r in sel),
            # Outcomes count every row of the engine, Go failures included.
            "outcomes": {outcome: sum(r["outcome"] == outcome for r in engine_rows)
                         for outcome in sorted({r["outcome"] for r in engine_rows})},
            "max_pdf_go_variants": max((r["go_variants"] for r in engine_rows if r["format"] == "pdf"), default=0),
        }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps({"source_commit": references.SOURCE_COMMIT,
                                     "measurement": "isolated child getrusage; perf_counter wall seconds; RSS bytes",
                                     "binaries": {impl: {"path": str(binary.resolve()), "sha256": hashlib.sha256(binary.read_bytes()).hexdigest()}
                                                  for impl, binary in (("go", args.go), ("rust", args.rust))},
                                     "summary": summary, "rows": rows}, indent=1) + "\n")
    for row in rows:
        if row["outcome"] in (mapseed.NO_RUST_MATCH, mapseed.ORACLE_MISSING):
            print(f"FAIL {row['outcome']}: {row['engine']}/{row['format']} {row['case']}")
        elif row["outcome"] in (mapseed.MAPSEED_MATCH, mapseed.KNOWN_MAPSEED):
            print(f"{row['outcome']} (seeds {','.join(map(str, row['mapseed']['mapseed_seeds']))}): "
                  f"{row['engine']}/{row['format']} {row['case']}")
    if any(row["outcome"] == mapseed.ORACLE_MISSING for row in rows):
        print(f"error: {oracle.message()}", file=sys.stderr)
    if args.record_mapseed:
        added = mapseed.record_cases(registry, recorded, "perf-bench")
        print(f"recorded {added} new map-order-dependent inputs in {registry.path}")
    for engine, s in summary.items():
        print(f"{engine}: rust/go wall {s['wall_ratio']}x (geomean {s['wall_geomean']}x, total {s['wall_total_ratio']}x) cpu {s['cpu_ratio']}x (total {s['cpu_total_ratio']}x) rss {s['rss_ratio']}x; identical {s['identical']}/{s['cases']}"
              f"; outcomes {s['outcomes']}; max PDF Go variants {s['max_pdf_go_variants']}")


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "--measure-child":
        measure_child(sys.argv[2:])
    else:
        main()
