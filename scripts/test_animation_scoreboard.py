"""Output inventory contracts for the animation scoreboard."""

import hashlib
import importlib
import json
from subprocess import CompletedProcess
from types import SimpleNamespace
import unittest
from unittest.mock import patch

A = importlib.import_module("animation-scoreboard")


def svg_tree(svg=b"<svg/>"):
    children = {"folder/child.svg": svg} if svg is not None else {}
    manifest = {
        "format": "d2-board-output",
        "version": 1,
        "files": [{"path": name, "sha256": hashlib.sha256(data).hexdigest()}
                  for name, data in children.items()],
        "directories": ["folder"] if children else [],
    }
    return {**{f"output/{name}": data for name, data in children.items()},
            A.SVG_TREE_MANIFEST: json.dumps(manifest).encode()}


class AnimationOutputContracts(unittest.TestCase):
    def compare(self, go, rust, source="layers: {folder: {a}}", fmt="svg"):
        def run(command, timeout, *, cwd, env):
            for name, data in captures[command[0]].items():
                path = cwd / "render" / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
            return CompletedProcess(command, 0, b"", b"")

        captures = {"go": go, "rust": rust}
        args = SimpleNamespace(go="go", rust="rust", timeout=2)
        with patch.object(A, "run", run):
            return A.compare(A.Board("test", source), fmt, args)

    def test_matches_full_rootless_svg_tree(self):
        for files in (svg_tree(), svg_tree(None)):
            with self.subTest(files=files.keys()):
                self.assertEqual(self.compare(files, files)["outcome"], "svg-tree-match")
        self.assertEqual(self.compare(svg_tree(), svg_tree(b"<svg><g/></svg>"))["outcome"],
                         "svg bytes")

    def test_incomplete_or_corrupt_tree_fails_even_when_both_clis_emit_it(self):
        valid = svg_tree()
        manifest = json.loads(valid[A.SVG_TREE_MANIFEST])
        manifest["directories"].append("missing-folder")
        for files in ({A.SVG_TREE_MANIFEST: valid[A.SVG_TREE_MANIFEST]},
                      {**valid, "output/folder/child.svg": b"<svg><g/></svg>"},
                      {**valid, A.SVG_TREE_MANIFEST: json.dumps(manifest).encode()},
                      svg_tree(b"<svg>")):
            with self.subTest(files=files):
                self.assertEqual(self.compare(files, files)["outcome"],
                                 "invalid-output vs invalid-output")

    def test_blank_svg_is_inapplicable_only_if_both_clis_emit_nothing(self):
        self.assertEqual(self.compare({}, {}, source=" ")["outcome"],
                         "inapplicable-empty-cli-output")
        self.assertEqual(self.compare({}, {"output.svg": b"<svg/>"}, source="")["outcome"],
                         "empty vs rendered")
        self.assertEqual(self.compare({}, {}, source="a")["outcome"],
                         "invalid-output vs invalid-output")
        for fmt in ("gif", "mp4", "webm"):
            with self.subTest(fmt=fmt):
                self.assertEqual(self.compare({}, {}, source="", fmt=fmt)["outcome"],
                                 "invalid-output vs invalid-output")
