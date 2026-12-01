"""Generator for recipe mathtext-txt-font-subset (tools/fixtures/mathtext-txt.toml).

Builds tools/font-subset-oracle against pinned Go source trees and writes
one JSON object per line inside an array:

- crates/d2-rs-text/tests/fixtures/font_subset/oracle_cases.json:
  `font-subset-oracle cases` over every bundled family x style and the
  corpora of tools/fixtures/inputs/mathtext-txt/font-subset-corpora.json
  (cut SFNT, WOFF and GetEncodedSubset data-URI digests);
- crates/d2-rs-text/tests/fixtures/font_subset/golden_fonts.json:
  `font-subset-oracle golden` recovers the corpus of each historical WOFF
  subset and passes it to the pinned GetEncodedSubset implementation.
"""
from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixture_recipe  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
CASES = "crates/d2-rs-text/tests/fixtures/font_subset/oracle_cases.json"
GOLDEN = "crates/d2-rs-text/tests/fixtures/font_subset/golden_fonts.json"
FAMILIES = ["SourceSansPro", "SourceCodePro", "HandDrawn"]
STYLES = ["regular", "bold", "semibold", "italic"]


def build(upstream: Path, work: Path, name: str) -> Path:
    package = "cmd/d2rs-font-subset"
    overlay = work / f"{name}.json"
    overlay.write_text(json.dumps({"Replace": {
        str(upstream / package / "main.go"): str(ROOT / "tools/font-subset-oracle/main.go")
    }}))
    binary = work / "bin" / name
    subprocess.run(["go", "build", "-mod=readonly", "-overlay", str(overlay), "-o", str(binary), f"./{package}"],
                   cwd=upstream, env=fixture_recipe.go_env(), check=True, stdout=sys.stderr)
    return binary


def lines(rows: list[dict]) -> str:
    return "[\n" + ",\n".join(json.dumps(r) for r in rows) + "\n]\n"


def capture_cases(binary: Path, cases: Path, requests: list[dict]) -> list[dict]:
    cases.write_text(json.dumps(requests))
    out = subprocess.run([str(binary), "cases", str(cases)], env=fixture_recipe.go_env(), check=True,
                         capture_output=True, text=True).stdout
    results = json.loads(out)
    if len(results) != len(requests):
        sys.exit(f"font-subset-oracle returned {len(results)} cases for {len(requests)} requests")
    return results


def main() -> None:
    upstream = Path(fixture_recipe._env("D2RS_UPSTREAM"))
    work = fixture_recipe.workdir()
    binary = build(upstream, work, "font-subset-oracle")
    corpora = json.loads((ROOT / "tools/fixtures/inputs/mathtext-txt/font-subset-corpora.json").read_text())
    cases = work / "cases.json"
    results = capture_cases(binary, cases, [{"family": f, "style": s, "corpus": c}
                                           for f in FAMILIES for s in STYLES for c in corpora])
    keys = ("family", "style", "corpus", "cut_sha256", "woff_sha256", "uri_sha256")
    fixture_recipe.output(CASES).write_text(lines([{k: r[k] for k in keys} for r in results]))
    corpus = Path(fixture_recipe._env("D2RS_E2E_CORPUS"))
    svgs = sorted(str(p) for p in (corpus / "e2etests/testdata").rglob("*.exp.svg"))
    if not svgs:
        sys.exit(f"No SVGs in historical e2e corpus: {corpus}")
    historical = build(corpus, work, "font-subset-e2e-corpus")
    run = subprocess.run([str(historical), "golden", *svgs], env=fixture_recipe.go_env(), capture_output=True, text=True)
    sys.stderr.write(run.stderr)
    if run.returncode != 0:
        sys.exit(f"font-subset-oracle golden failed ({run.returncode})")
    rows = [json.loads(line) for line in run.stdout.splitlines() if line.strip()]
    if not rows:
        sys.exit("font-subset-oracle recovered no font cases from the historical corpus")
    results = capture_cases(binary, cases, [{"family": r["family"], "style": r["style"], "corpus": r["chars"]}
                                           for r in rows])
    for r, result in zip(rows, results, strict=True):
        r.update(cut_sha256=result["cut_sha256"], uri_sha256=result["uri_sha256"])
        if not r.get("golden_zlib_differs"):
            r.pop("golden_zlib_differs", None)
    fixture_recipe.output(GOLDEN).write_text(lines(rows))


if __name__ == "__main__":
    main()
