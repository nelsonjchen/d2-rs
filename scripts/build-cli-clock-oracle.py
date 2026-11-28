#!/usr/bin/env python3
"""Build the pinned CLI with explicit log/PDF clock injection via a Go overlay.

With --mapseed the build also gets build-mapseed-oracle.py's seedable map
order (tools/patches/go1.27-runtime-mapseed.patch through `go build
-overlay`), for harnesses that use a clock oracle and resample with map seeds
(differential-scoreboard.py --epoch, fuzz-differential.py --format pdf).
"""
import argparse
import json
import subprocess
import tempfile
from pathlib import Path

import mapseed
import references

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--mapseed", action="store_true", help="also apply the seedable map-order runtime patch")
    args = parser.parse_args()
    source = references.verify_source()
    output = args.output.resolve()
    assert not output.exists(), "use a fresh output path"
    env = references.release_go_env()
    with tempfile.TemporaryDirectory(prefix="clock-oracle-") as scratch:
        work = Path(scratch)
        overlay = json.loads(mapseed.runtime_overlay(scratch, env).read_text())["Replace"] if args.mapseed else {}
        for relative, old, new in (
            ("lib/log/prettyhandler.go", "timestamp := getFadedTimestamp(r.Time)",
             "timestamp := getFadedTimestamp(d2rsLogClock(r.Time))"),
            ("lib/pdf/pdf.go", "newGofPDF.SetMargins(0, 0, 0)",
             "newGofPDF.SetMargins(0, 0, 0)\n\td2rsPDFClock(newGofPDF)"),
        ):
            target = source / relative
            text = target.read_text()
            if text.count(old) != 1:
                raise RuntimeError(f"Clock injection point changed in {target}")
            replacement = work / target.name
            replacement.write_text(text.replace(old, new))
            overlay[str(target)] = str(replacement)
        for package in ("log", "pdf"):
            overlay[str(source / "lib" / package / "d2rs_clock.go")] = str(ROOT / "tools/cli-scoreboard" / f"{package}_clock.go")
        overlay_file = work / "clock-overlay.json"
        overlay_file.write_text(json.dumps({"Replace": overlay}))
        subprocess.run(["go", "build", *references.RELEASE_BUILD_FLAGS, "-overlay", str(overlay_file),
                        "-o", str(output), "."], cwd=source, env=env, check=True, timeout=300)
    references.verify_source()


if __name__ == "__main__":
    main()
