"""v0.10.0 surface sweep: seeded generators, PDF dictionary order, CLI and protocol comparison."""
import importlib.util
from pathlib import Path
import argparse
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).parent))
SPEC = importlib.util.spec_from_file_location("v010_surface_sweep", Path(__file__).with_name("v010-surface-sweep.py"))
SWEEP = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SWEEP)
import mapseed  # noqa: E402

FAKE_CLI = """#!{python}
import os, sys
mode = {mode!r}
args = sys.argv[1:]
if "fail" in mode:
    sys.stderr.write("err: input.d2:1:1: " + mode + "\\n"); sys.exit(1)
out = args[-1]
body = b"<svg/>"
if out.endswith(".pdf"):
    import importlib.util
    spec = importlib.util.spec_from_file_location("builder", {builder!r})
    builder = importlib.util.module_from_spec(spec); spec.loader.exec_module(builder)
    images, fonts = list(builder.IMAGES), list(builder.FONTS)
    if mode == "pdf-other-order":
        images, fonts = images[::-1], fonts[::-1]
    body = builder.fpdf(images, fonts, image_bytes={{"Ie77b": b"other"}} if mode == "pdf-content" else None)
if mode == "svg-other":
    body = b"<svg><g/></svg>"
open(out, "wb").write(body)
if mode == "stdout":
    print("extra")
sys.stderr.write("success: successfully compiled input.d2 to " + out + " in 12.5ms\\n")
"""

FAKE_MCP = """#!{python}
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if "id" in msg:
        result = {{"tag": {tag!r}, "method": msg["method"]}}
        sys.stdout.write(json.dumps({{"jsonrpc": "2.0", "id": msg["id"], "result": result}}) + "\\n"); sys.stdout.flush()
"""


class SurfaceSweepTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def fake(self, name, template, **fields):
        path = self.root / name
        builder = str(Path(__file__).with_name("test_pdfcanon.py"))
        path.write_text(template.format(python=sys.executable, builder=builder, **fields))
        path.chmod(0o755)
        return str(path)

    def opts(self, go, rust):
        return argparse.Namespace(go=go, go_clock=go, rust=rust, scratch=str(self.root / "scratch"),
                                  mapseed_seeds=(1,), clock_mapseed_seeds=(1,))

    def check(self, c, go_mode, rust_mode, template=FAKE_CLI):
        key = "tag" if template is FAKE_MCP else "mode"
        go, rust = self.fake("go", template, **{key: go_mode}), self.fake("rust", template, **{key: rust_mode})
        oracle = mapseed.Oracle(go, go)  # a same-output seeded oracle: differences stay mismatches
        registry = mapseed.Registry(self.root / "registry.json")
        _, kind, _, _, _ = SWEEP.check((c, self.opts(go, rust), oracle, oracle, registry, 0))
        return kind

    def test_generators_are_seeded_and_bounded(self):
        first = [c["files"] for c in SWEEP.all_cases(list(SWEEP.GENERATORS), 7, 6)]
        again = [c["files"] for c in SWEEP.all_cases(list(SWEEP.GENERATORS), 7, 6)]
        other = [c["files"] for c in SWEEP.all_cases(list(SWEEP.GENERATORS), 8, 6)]
        self.assertEqual(first, again)
        self.assertNotEqual(first, other)
        self.assertEqual(len(first), 6 * len(SWEEP.GENERATORS))

    def test_cli_comparison(self):
        svg = SWEEP.case("t", "svg", "a\n")
        pdf = SWEEP.case("t", "pdf", "a\n", fmt="pdf")
        self.assertTrue(pdf["clock"])
        self.assertIsNone(self.check(svg, "ok", "ok"))
        # fpdf map order is not a difference; PDF content is.
        self.assertIsNone(self.check(pdf, "ok", "pdf-other-order"))
        self.assertEqual(self.check(pdf, "ok", "pdf-content"), "output-diff")
        self.assertEqual(self.check(svg, "ok", "svg-other"), "output-diff")
        self.assertEqual(self.check(svg, "ok", "stdout"), "stdout-diff")
        self.assertEqual(self.check(svg, "ok", "fail-a"), "exit-diff")
        self.assertEqual(self.check(svg, "fail-a", "fail-b"), "error-diff")

    def test_protocol_sessions_compare_by_id(self):
        session = [{"method": "initialize", "params": {}}, {"method": "notifications/initialized", "notify": True}, {"method": "tools/list"}]
        c = SWEEP.case("mcp", "s", "a\n", argv=["mcp"], kind="mcp", session=session)
        self.assertIsNone(self.check(c, "same", "same", FAKE_MCP))
        self.assertEqual(self.check(c, "go", "rust", FAKE_MCP), "response-diff:initialize,tools/list")


if __name__ == "__main__":
    unittest.main()
