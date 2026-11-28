#!/usr/bin/env python3
"""Generate Unicode simple folding and lowercase for IR lookups."""
import argparse
import json
from pathlib import Path
import subprocess

from language_oracle import pinned_parser_unicode
from references import MANIFEST, REPORTS, ROOT, digest


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "crates/d2-rs-core/src/ir/fold.rs")
    parser.add_argument("--report", type=Path, default=REPORTS / "ir-unicode-reference.json")
    args = parser.parse_args()

    data, oracle_hash = pinned_parser_unicode()
    toolchain = MANIFEST["d2"]["go_toolchain"]
    output = [
        "// SPDX-License-Identifier: MPL-2.0",
        f'// Generated from pinned Go {toolchain.removeprefix("go")} Unicode {data["version"]}.',
    ]
    for name, function in (("fold", "simple_fold"), ("lower", "to_lower")):
        table = name.upper()
        output.extend([
            f"pub(super) fn {function}(r: char) -> char {{",
            "    let r = r as u32;",
            f"    let i = {table}.partition_point(|p| p.0 < r);",
            f"    char::from_u32({table}.get(i).filter(|p| p.0 == r).map_or(r, |p| p.1)).unwrap()",
            "}",
            f"const {table}: &[(u32, u32)] = &[",
        ])
        output.extend(f"    (0x{lo:x}, 0x{hi:x})," for lo, hi in data[name])
        output.append("];")
    args.output.write_text("\n".join(output) + "\n")
    subprocess.run(["rustfmt", "--edition", "2024", str(args.output)], check=True)

    report = {
        "toolchain": toolchain,
        "unicode": data["version"],
        "fold_mappings": len(data["fold"]),
        "lower_mappings": len(data["lower"]),
        "oracle_sha256": oracle_hash,
        "table_sha256": digest(args.output),
    }
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
