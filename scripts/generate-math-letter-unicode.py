#!/usr/bin/env python3
"""Generate the math lexer's Go IsLetter table from the pinned oracle."""
import argparse
from pathlib import Path
import subprocess

from language_oracle import pinned_parser_unicode
from references import MANIFEST


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()

    data, _ = pinned_parser_unicode()
    toolchain = MANIFEST["d2"]["go_toolchain"].removeprefix("go")
    letters = data["tables"]["letter"]
    output = [
        "// SPDX-License-Identifier: MPL-2.0",
        f"// Go {toolchain} unicode.IsLetter.",
        f'// Go Authors BSD-3-Clause; Unicode {data["version"]}.',
        "pub fn is_letter(r: char) -> bool {",
        "    let r = r as u32;",
        "    let i = LETTER.partition_point(|range| range.1 < r);",
        "    LETTER.get(i).is_some_and(|range| range.0 <= r)",
        "}",
        "const LETTER: &[(u32, u32)] = &[",
    ]
    output.extend(f"    (0x{lo:x}, 0x{hi:x})," for lo, hi in letters)
    output.append("];")
    args.output.write_text("\n".join(output) + "\n")
    subprocess.run(["rustfmt", "--edition", "2024", str(args.output)], check=True)
    print(f"letter ranges {len(letters)} codepoints {sum(hi - lo + 1 for lo, hi in letters)}")


if __name__ == "__main__":
    main()
