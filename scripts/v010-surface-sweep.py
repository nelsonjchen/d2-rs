#!/usr/bin/env python3
"""D2 v0.10.0 surface sweep: every new registry entry plus seeded generators, d2-rs vs Go.

usage: v010-surface-sweep.py <d2-rs> [--go GO] [--go-clock CLOCK] [--only groups] [--seed N] [--count N]
                             [--out DIR] [--workers 3] [--go-mapseed P] [--go-clock-mapseed P] [--mapseed-seeds 1-4]

Registries (enumerated from the pinned source where it has a table):
  themes     every d2themescatalog theme x output format (svg png pdf pptx gif txt), and
             every entry route (--theme id/name/hyphen/upper, --dark-theme, D2_THEME,
             vars.d2-config.theme-id/dark-theme-id) plus invalid names
  elk        every elk-go algorithm id (short, qualified, cased, unknown) and every
             d2elklayout diagramOptions entry with valid, edge and invalid values,
             through the CLI flag and vars.d2-config.data, on a flat and a compound board
  config     every vars.d2-config key (validateConfigs) with valid, edge and invalid values
             (SVG, plus PNG, PDF, PPTX and GIF for the keys that reach those exports),
             data.dagre-nodesep/edgesep, and flag-versus-source precedence
  cli        new CLI surface: --allow-local-files, --allow-private-network, --animate-duration,
             D2_STDOUT_FORMAT, d2 fmt Markdown/stdin/--check/--diff, subcommand help
  syntax     relaxed syntax, hash labels, keyword variable names, reserved-key casing
             (render, d2 fmt - and d2 validate per input)
  globs      board globs and recursive edge selectors (curated)
  lsp        d2 lsp sessions: lifecycle errors, every textDocument method, and the
             position methods at every line's start, token, middle, end and past it
  lspx       d2 lsp cursor documents from the Go lspserver tests: every position method per document,
             plus Go encoding/json -32602 parameter errors
  mcp        d2 mcp sessions: tools/list, guide, check, render (png svg txt), resources, bad arguments
Generators (seeded by --seed, --count cases each):
  anim       step interpolation combos (numeric, color, gradient, opacity, decoration, variables)
  crossings  crossing-gap geometry (dash, sketch, stroke-width, gradient, animated, transparent)
  motion     grid and TALA step motion
  motion-export  the same motion boards as PPTX or GIF
  boardglobs board globs across layers, scenarios and steps

Each case runs Go and d2-rs in the same absolute working directory (recreated
between runs) and compares the exit code, the complete stdout, the normalized
stderr (temp paths and durations masked) and every file the run leaves in the
directory. PPTX bytes compare as written and PDFs (files and PDF stdout) in
scripts/pdfcanon.py's order-free canonical form, since go-pdf/fpdf v0.12.0
numbers image and font objects and orders the /XObject and /Font dicts in Go
map order (fpdf.go:4742, :4842) and stamps the wall clock. PDF and PPTX cases
run against the clock oracle (build-cli-clock-oracle.py) with
SOURCE_DATE_EPOCH and resample under --clock-mapseed-seeds. A differing case is rerun
under Go and resampled with the seedable-map oracle (scripts/mapseed.py):
mapseed-match and known-mapseed pass. Protocol sessions compare responses by
request id and the last diagnostics per URI. Findings go to --out as
<group>/<name>/ witness directories (input files plus case.json) and a
findings.jsonl index; the summary line is `DONE {json}`.
"""
import argparse, base64, concurrent.futures as cf, hashlib, itertools, json, os, random, re, shutil, subprocess, sys, tempfile, threading, time
from pathlib import Path

import mapseed
import pdfcanon
import references

EPOCH = "946782245"
TIMEOUT = 90
def _png(width=16, height=16):
    import struct, zlib
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
    rows = b"".join(b"\x00" + bytes([40, 120, 200, 255]) * width for _ in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))


ICON_PNG = _png()
ICON_SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="10" fill="#36c"/></svg>'
FORMATS = ("svg", "png", "pdf", "pptx", "gif", "txt")
CLOCK_FORMATS = ("pdf", "pptx")


def case(group, name, source=None, args=(), fmt="svg", files=None, env=None, stdin=None, argv=None, kind="cli", session=None):
    """One case. argv overrides the default `<args> input.d2 out.<fmt>` command line."""
    all_files = dict(files or {})
    if source is not None:
        all_files["input.d2"] = source
    if argv is None:
        argv = [*args, "input.d2", f"out.{fmt}"]
    clock = any(a.endswith(tuple(f".{f}" for f in CLOCK_FORMATS)) for a in argv) or (env or {}).get("D2_STDOUT_FORMAT") in CLOCK_FORMATS \
        or any(a in ("--stdout-format=pdf", "--stdout-format=pptx") for a in argv)
    return {"group": group, "name": name, "files": all_files, "argv": list(argv), "env": dict(env or {}), "stdin": stdin,
            "kind": kind, "session": session, "clock": clock}


# ---------------------------------------------------------------- source tables

def source_path(rel):
    return references.SOURCE_CHECKOUT / rel


def theme_catalog():
    """(id, name) for every theme file in d2themes/d2themescatalog."""
    themes = []
    for f in sorted(source_path("d2themes/d2themescatalog").glob("*.go")):
        text = f.read_text()
        i, n = re.search(r"\bID:\s*(\d+)", text), re.search(r'\bName:\s*"([^"]+)"', text)
        if i and n:
            themes.append((int(i.group(1)), n.group(1)))
    assert len(themes) >= 20, themes
    return sorted(themes)


def elk_diagram_options():
    text = source_path("d2layouts/d2elklayout/options.go").read_text()
    block = re.search(r"var diagramOptions = \[\]string\{(.*?)\}", text, re.S).group(1)
    return re.findall(r'"([^"]+)"', block)


def elk_go_algorithms():
    """Algorithm ids elk-go registers, from the module version pinned in the source go.mod."""
    version = re.search(r"github.com/d2lang/elk-go (v\S+)", source_path("go.mod").read_text()).group(1)
    cache = Path(os.environ.get("GOMODCACHE", references.ROOT / ".reference/go-mod/pkg/mod"))
    module = cache / f"github.com/d2lang/elk-go@{version}"
    if not module.is_dir():
        print(f"warning: {module} missing; ELK algorithm list not checked", file=sys.stderr)
        return None
    ids = set()
    for f in module.rglob("*.go"):
        if f.name.endswith("_test.go") or "/oracle/" in str(f):
            continue
        for line in f.read_text().splitlines():
            if "Kind:" not in line:  # option declarations also use ID: "org.eclipse.elk..."
                ids.update(re.findall(r'(?:AlgorithmID\s*=|\bID:)\s*"org\.eclipse\.elk\.([A-Za-z]+)"', line))
    return ids


ELK_ALGORITHMS = ["layered", "force", "stress", "mrtree", "radial", "box", "rectpacking", "fixed", "sporeOverlap",
                  "sporeCompaction", "random", "org.eclipse.elk.layered", "org.eclipse.elk.force", "org.eclipse.elk.radial",
                  "ORG.ECLIPSE.ELK.STRESS", "MrTree", "SPOREOVERLAP", "org.eclipse.elk.sporecompaction", "bogus", ""]
NUM = ["0", "15", "33.5", "-1", "NaN", "Inf", "abc"]
INT = ["0", "25", "-1", "2.5", "abc"]
BOOL = ["true", "false", "TRUE", "yes"]
ELK_VALUES = {
    "elk-algorithm": None,  # enumerated separately
    "elk-forceModel": (["fruchterman_reingold", "eades", "EADES", "bogus"], "force"),
    "elk-forceRepulsion": (NUM, "force"),
    "elk-stressDesiredEdgeLength": (["0", "40", "120.5", "-3", "NaN", "abc"], "stress"),
    "elk-mrtreeSearchOrder": (["dfs", "bfs", "BFS", "bogus"], "mrtree"),
    "elk-mrtreeWeighting": (["model_order", "descendants", "fan", "bogus"], "mrtree"),
    "elk-radialRadius": (NUM, "radial"),
    "elk-radialWedgeCriteria": (["node_size", "leaf_number", "bogus"], "radial"),
    "elk-radialCompactor": (["none", "radial_compaction", "wedge_compaction", "bogus"], "radial"),
    "elk-nodeNode": (NUM, None), "elk-edgeNode": (NUM, None), "elk-edgeEdge": (NUM, None),
    "elk-edgeRouting": (["orthogonal", "polyline", "POLYLINE", "splines"], None),
    "elk-wrappingStrategy": (["off", "single_edge", "multi_edge", "bogus"], None),
    "elk-forceNodeModelOrder": (BOOL, None), "elk-feedbackEdges": (BOOL, None), "elk-mergeEdges": (BOOL, None),
    "elk-nodeNodeBetweenLayers": (INT, None), "elk-edgeNodeBetweenLayers": (INT, None),
    "elk-edgeEdgeBetweenLayers": (INT, None), "elk-nodeSelfLoop": (INT, None),
    "elk-padding": (["[top=10,left=20,bottom=5,right=0]", "[top=1]", "[left=-4]", "bogus"], None),
}
ELK_FLAT = "a -> b -> c\na -> c\nb -> d: label\nd -> a\na -> a: self\ne -> f\n"
ELK_COMPOUND = ("x: {a -> b; b -> b: loop}\ny: {c; d}\nx.a -> y.c\nx -> y: between\n"
                "t: {shape: sql_table; id: int; ref: int}\nx.b -> t.ref\ny.d -> t.id\n")

THEME_BOARD = """direction: right
title: Themes {shape: text; near: top-center}
c: Container {
  a: Alpha
  b: Beta {shape: cylinder}
  a -> b: link
}
t: {shape: sql_table; id: int {constraint: primary_key}; name: text}
k: {shape: class; +f: int; -m(): bool}
code: |go
  func f() int { return 1 }
|
md: |md
  # Head
  - item **bold**
|
c.b -> t.id
k -> md
p: {shape: person}
p -> c.a: hi {style.animated: true}
h: {shape: hexagon; style.multiple: true}
p -> h
steps: {
  s1: {h.style.fill: "#f6c"}
  s2: {n: new}
}
"""


def fmt_args(fmt):
    return ["--animate-interval=400"] if fmt == "gif" else []


def themes_cases():
    out = []
    catalog = theme_catalog()
    for tid, name in catalog:
        slug = name.lower().replace(" ", "-")
        for fmt in FORMATS:
            out.append(case("themes", f"{slug}-{fmt}", THEME_BOARD, ["--theme", slug, *fmt_args(fmt)], fmt))
        q = f'"{name}"' if " " in name else name
        routes = {
            "id": dict(args=["--theme", str(tid)]),
            "exact": dict(args=["--theme", name]),
            "upper": dict(args=["--theme", name.upper().replace(" ", "-")]),
            "dark": dict(args=["--theme", "0", "--dark-theme", slug]),
            "env": dict(env={"D2_THEME": name}),
            "env-dark": dict(env={"D2_DARK_THEME": slug}),
            "src": dict(source=f"vars: {{d2-config: {{theme-id: {q}}}}}\n" + THEME_BOARD),
            "src-id": dict(source=f"vars: {{d2-config: {{theme-id: {tid}}}}}\n" + THEME_BOARD),
            "src-dark": dict(source=f"vars: {{d2-config: {{dark-theme-id: {slug}}}}}\n" + THEME_BOARD),
            "src-sketch": dict(source=f"vars: {{d2-config: {{theme-id: {slug}; sketch: true}}}}\n" + THEME_BOARD),
        }
        for route, spec in routes.items():
            out.append(case("themes", f"{slug}-route-{route}", spec.get("source", THEME_BOARD), spec.get("args", []), "svg", env=spec.get("env")))
    for bad in ["bogus", "9999", "", "terminal-", "Terminal Grey", "-1", "1.5", "dark", "neutral"]:
        out.append(case("themes", f"invalid-flag-{bad or 'empty'}", THEME_BOARD, ["--theme", bad], "svg"))
        out.append(case("themes", f"invalid-dark-{bad or 'empty'}", THEME_BOARD, ["--dark-theme", bad], "svg"))
        out.append(case("themes", f"invalid-env-{bad or 'empty'}", THEME_BOARD, [], "svg", env={"D2_THEME": bad}))
        v = f'"{bad}"' if not bad or " " in bad else bad
        out.append(case("themes", f"invalid-src-{bad or 'empty'}", f"vars: {{d2-config: {{theme-id: {v}}}}}\n" + THEME_BOARD))
        out.append(case("themes", f"invalid-src-dark-{bad or 'empty'}", f"vars: {{d2-config: {{dark-theme-id: {v}}}}}\n" + THEME_BOARD))
    out.append(case("themes", "subcommand-themes", argv=["themes"]))
    out.append(case("themes", "flag-and-src", f"vars: {{d2-config: {{theme-id: terminal}}}}\n" + THEME_BOARD, ["--theme", "origami"]))
    return out


def elk_cases():
    out = []
    registered = elk_go_algorithms()
    if registered is not None:
        missing = registered - set(ELK_ALGORITHMS)
        assert not missing, f"ELK algorithm list out of date with elk-go: {sorted(missing)}"
    options = elk_diagram_options()
    missing = set(options) ^ set(ELK_VALUES)
    assert not missing, f"ELK option table out of date with options.go: {sorted(missing)}"
    for bname, board in (("flat", ELK_FLAT), ("compound", ELK_COMPOUND)):
        for alg in ELK_ALGORITHMS:
            slug = alg.replace(".", "_") or "empty"
            out.append(case("elk", f"alg-{slug}-flag-{bname}", board, ["--layout=elk", f"--elk-algorithm={alg}"]))
            v = f'"{alg}"' if not alg else alg
            out.append(case("elk", f"alg-{slug}-data-{bname}", f"vars: {{d2-config: {{layout-engine: elk; data: {{elk-algorithm: {v}}}}}}}\n" + board))
            if alg in ("force", "stress", "mrtree", "radial", "layered"):
                out.append(case("elk", f"alg-{slug}-png-{bname}", board, ["--layout=elk", f"--elk-algorithm={alg}"], "png"))
        for opt, spec in ELK_VALUES.items():
            if spec is None:
                continue
            values, alg = spec
            algs = [alg] if alg else [None, "mrtree"] if opt in ("elk-edgeNode", "elk-nodeNode") else [None]
            for a, value in itertools.product(algs, values):
                pre = [f"--elk-algorithm={a}"] if a else []
                tag = f"{opt}-{value}-{a or 'default'}-{bname}".replace("/", "_")
                out.append(case("elk", f"opt-flag-{tag}", board, ["--layout=elk", *pre, f"--{opt}={value}"]))
                data = (f"elk-algorithm: {a}; " if a else "") + f"{opt}: \"{value}\""
                out.append(case("elk", f"opt-data-{tag}", f"vars: {{d2-config: {{data: {{{data}}}}}}}\n" + board, ["--layout=elk"]))
            out.append(case("elk", f"opt-data-nonscalar-{opt}-{bname}", f"vars: {{d2-config: {{data: {{{opt}: [1; 2]}}}}}}\n" + board, ["--layout=elk"]))
            out.append(case("elk", f"opt-flag-on-dagre-{opt}-{bname}", board, ["--layout=dagre", f"--{opt}={values[0]}"]))
    out.append(case("elk", "layout-help-elk", argv=["layout", "elk"]))
    out.append(case("elk", "flag-and-data", "vars: {d2-config: {data: {elk-algorithm: force}}}\n" + ELK_FLAT, ["--layout=elk", "--elk-algorithm=stress"]))
    return out


CONFIG_BOARD = """a: A {tooltip: tip; link: https://example.com}
a -> b -> c
b -> d: e
steps: {
  s1: {a.style.fill: red; a.width: 200}
  s2: {a.style.fill: blue; a.width: 80}
}
"""
CONFIG_VALUES = {
    "animate-duration": ["0", "250", "1s", "250ms", "1.5", "-5", "abc", "11m", "1us", "0s"],
    "animate-interval": ["0", "500", "2s", "-1", "abc", "1.5", "500us"],
    "sketch": ["true", "false", "TRUE", "1", "abc"],
    "scale": ["0.5", "2", "1", "-1", "0", "-2", "abc", "NaN", "Inf"],
    "force-appendix": ["true", "false", "abc"],
    "pad": ["0", "50", "-5", "abc", "1.5"],
    "layout-engine": ["dagre", "elk", "tala", "ELK", "bogus"],
    "center": ["true", "false", "abc"],
    "theme-id": ["1", "terminal", "Terminal", "\"Dark Mauve\"", "bogus"],
    "dark-theme-id": ["200", "dark-mauve", "bogus"],
}
# Keys whose value reaches PPTX and GIF export (scale, padding, appendix, sketch, theme, timing).
CONFIG_EXPORT_KEYS = ("scale", "pad", "force-appendix", "sketch", "theme-id", "center", "animate-duration", "animate-interval")
OVERRIDES = {"valid": "{B1: red; N7: \"#abc\"; AA4: \"#123456\"}", "lower": "{b1: red; n2: blue}",
             "bad-code": "{Q1: red}", "bad-color": "{B1: notacolor}", "scalar": "red", "empty": "{}"}


def config_cases():
    out = []
    for key, values in CONFIG_VALUES.items():
        fmts = ["svg", "png"] if key in ("scale", "force-appendix", "pad", "sketch", "theme-id") else ["svg"]
        if key == "force-appendix":
            fmts.append("pdf")
        if key == "animate-interval":
            fmts.append("gif")
        if key in CONFIG_EXPORT_KEYS:
            fmts += [f for f in ("pptx", "gif") if f not in fmts]
        for value in values:
            for fmt in fmts:
                src = f"vars: {{d2-config: {{{key}: {value}}}}}\n" + CONFIG_BOARD
                extra = []
                if key == "animate-duration":
                    extra = ["--animate-interval=600"]
                elif fmt == "gif" and key != "animate-interval":
                    extra = fmt_args(fmt)
                out.append(case("config", f"{key}-{value}-{fmt}".replace('"', "").replace(" ", "_"), src, extra, fmt))
        out.append(case("config", f"{key}-needs-value", f"vars: {{d2-config: {{{key}: {{x: 1}}}}}}\n" + CONFIG_BOARD))
        out.append(case("config", f"{key}-in-layer", "layers: {l: {vars: {d2-config: {" + key + ": " + values[0] + "}}; z}}\n" + CONFIG_BOARD))
    for name, ov in OVERRIDES.items():
        out.append(case("config", f"theme-overrides-{name}", f"vars: {{d2-config: {{theme-overrides: {ov}}}}}\n" + THEME_BOARD))
        out.append(case("config", f"dark-theme-overrides-{name}", f"vars: {{d2-config: {{dark-theme-overrides: {ov}}}}}\n" + THEME_BOARD, ["--dark-theme=200"]))
    for key in ("dagre-nodesep", "dagre-edgesep"):
        for value in ["0", "10", "200", "-5", "abc", "2.5", "[1; 2]"]:
            src = f"vars: {{d2-config: {{data: {{{key}: {value}}}}}}}\n" + ELK_COMPOUND
            out.append(case("config", f"data-{key}-{value}", src, ["--layout=dagre"]))
        out.append(case("config", f"data-{key}-flag-wins", f"vars: {{d2-config: {{data: {{{key}: 200}}}}}}\n" + ELK_COMPOUND, ["--layout=dagre", f"--{key}=5"]))
        out.append(case("config", f"flag-{key}", ELK_COMPOUND, ["--layout=dagre", f"--{key}=90"]))
    out.append(case("config", "unknown-key", "vars: {d2-config: {bogus: 1}}\na"))
    out.append(case("config", "not-root", "x: {vars: {d2-config: {pad: 1}}}\na"))
    for flag, key, fv, sv in (("--pad", "pad", "10", "50"), ("--scale", "scale", "2", "0.5"), ("--theme", "theme-id", "1", "300"),
                              ("--animate-interval", "animate-interval", "300", "900"), ("--sketch", "sketch", None, "false"),
                              ("--center", "center", None, "false"), ("--force-appendix", "force-appendix", None, "false"),
                              ("--animate-duration", "animate-duration", "100", "700"), ("--layout", "layout-engine", "elk", "dagre")):
        arg = [flag] if fv is None else [f"{flag}={fv}"]
        extra = ["--animate-interval=600"] if key == "animate-duration" else []
        for fmt in ("svg", "png", "pptx", "gif"):
            if fmt == "gif" and key not in ("animate-interval", "animate-duration"):
                continue
            out.append(case("config", f"precedence-{key}-{fmt}", f"vars: {{d2-config: {{{key}: {sv}}}}}\n" + CONFIG_BOARD, [*arg, *extra], fmt))
    return out


LIB = "x: from lib\ny: {shape: image; icon: ./icon.png}\n"
LOCAL_BOARD = "a: A {icon: ./icon.png}\nb: {shape: image; icon: ./icon.svg}\nl: @lib\na -> b\n"
MD_FILE = """# Title

```d2
a->b:   x
c:{d}
```

text between

~~~d2
x    ->    y
~~~

```d2
already -> formatted
```

```go
not   d2
```
"""
MD_BAD = "# T\n\n```d2\na -> {\n```\n\n```d2\nunterminated -> fence\n"


def cli_cases():
    out = []
    files = {"lib.d2": LIB, "icon.png": ICON_PNG, "icon.svg": ICON_SVG}
    for name, args, env in (("default", [], {}), ("false", ["--allow-local-files=false"], {}), ("true", ["--allow-local-files=true"], {}),
                            ("env-false", [], {"D2_ALLOW_LOCAL_FILES": "false"}), ("env-0", [], {"D2_ALLOW_LOCAL_FILES": "0"}),
                            ("env-bogus", [], {"D2_ALLOW_LOCAL_FILES": "bogus"}), ("bare", ["--allow-local-files"], {}),
                            ("flag-bogus", ["--allow-local-files=maybe"], {})):
        for fmt in ("svg", "png", "pdf"):
            out.append(case("cli", f"allow-local-files-{name}-{fmt}", LOCAL_BOARD, args, fmt, files=files, env=env))
    out.append(case("cli", "allow-local-files-false-noimport", "a: A {icon: ./icon.png}\n", ["--allow-local-files=false"], "png", files=files))
    out.append(case("cli", "allow-local-files-false-import-only", "l: @lib\n", ["--allow-local-files=false"], files={"lib.d2": "z\n"}))
    for name, args, env in (("flag-bogus", ["--allow-private-network=maybe"], {}), ("env-bogus", [], {"D2_ALLOW_PRIVATE_NETWORK": "bogus"}),
                            ("env-true", [], {"D2_ALLOW_PRIVATE_NETWORK": "true"})):
        out.append(case("cli", f"allow-private-network-{name}", "a -> b\n", args, env=env))
    for value in ["0", "300", "-1", "abc", "600001"]:
        for fmt in ("svg", "gif"):
            out.append(case("cli", f"animate-duration-{value}-{fmt}", CONFIG_BOARD, [f"--animate-duration={value}", "--animate-interval=500"], fmt))
    out.append(case("cli", "animate-duration-no-interval", CONFIG_BOARD, ["--animate-duration=300"]))
    out.append(case("cli", "animate-duration-env", CONFIG_BOARD, ["--animate-interval=500"], env={"D2_ANIMATE_DURATION": "300"}))
    for fmt in ("svg", "png", "txt", "ascii", "pdf", "pptx", "gif", "bogus"):
        out.append(case("cli", f"stdout-env-{fmt}", "a -> b: x\n", argv=["input.d2", "-"], env={"D2_STDOUT_FORMAT": fmt}))
    out.append(case("cli", "stdout-flag-txt", "a -> b: x\n", argv=["--stdout-format=txt", "input.d2", "-"]))
    out.append(case("cli", "stdout-flag-over-env", "a -> b: x\n", argv=["--stdout-format=txt", "input.d2", "-"], env={"D2_STDOUT_FORMAT": "svg"}))
    out.append(case("cli", "txt-tala-source", "vars: {d2-config: {layout-engine: tala}}\na -> b -> c\n", [], "txt"))
    md = {"README.md": MD_FILE}
    out.append(case("cli", "fmt-md", files=md, argv=["fmt", "README.md"]))
    out.append(case("cli", "fmt-md-check", files=md, argv=["fmt", "--check", "README.md"]))
    out.append(case("cli", "fmt-md-check-diff", files=md, argv=["fmt", "--check", "--diff", "README.md"]))
    out.append(case("cli", "fmt-md-diff", files=md, argv=["fmt", "--diff", "README.md"]))
    out.append(case("cli", "fmt-md-bad", files={"README.md": MD_BAD}, argv=["fmt", "README.md"]))
    out.append(case("cli", "fmt-markdown-ext", files={"doc.markdown": MD_FILE}, argv=["fmt", "doc.markdown"]))
    out.append(case("cli", "fmt-md-clean", files={"README.md": "# x\n\n```d2\na -> b\n```\n"}, argv=["fmt", "--check", "README.md"]))
    out.append(case("cli", "fmt-two-files", files={"a.d2": "a->b\n", "README.md": MD_FILE}, argv=["fmt", "a.d2", "README.md"]))
    for name, text in (("formatted", "a -> b\n"), ("unformatted", "a->b:   x\nc:{d}\n"), ("error", "a -> {\n"), ("empty", "")):
        out.append(case("cli", f"fmt-stdin-{name}", argv=["fmt", "-"], stdin=text.encode()))
        out.append(case("cli", f"fmt-stdin-check-{name}", argv=["fmt", "--check", "-"], stdin=text.encode()))
    out.append(case("cli", "fmt-diff-d2", files={"a.d2": "a->b\n"}, argv=["fmt", "--diff", "a.d2"]))
    out.append(case("cli", "fmt-check-d2", files={"a.d2": "a->b\n"}, argv=["fmt", "--check", "a.d2"]))
    out.append(case("cli", "fmt-same-input-output", files={"a.d2": "a->b\n"}, argv=["a.d2", "a.d2"]))
    for argv in (["--help"], ["layout"], ["layout", "dagre"], ["layout", "tala"], ["lsp", "--help"], ["mcp", "--help"],
                 ["mcp", "--timeout=0"], ["mcp", "extra"], ["mcp", "--root=/nonexistent-dir"], ["lsp", "extra"], ["fmt", "--help"], ["validate", "input.d2"]):
        out.append(case("cli", "cmd-" + "-".join(a.strip("-").replace("/", "_") for a in argv), "a -> b\n", argv=argv))
    out.append(case("cli", "validate-error", "a -> {\n", argv=["validate", "input.d2"]))
    out.append(case("cli", "isometric-flag", "a -> b\n", ["--isometric"]))
    out.append(case("cli", "isometric-config", "vars: {d2-config: {isometric: true}}\na -> b\n"))
    return out


SYNTAX = {
    "dollar-label": "a: cost $5\nb: $ total\na -> b",
    "hash-label": "a: #oncall\nb: \"#quoted\"\na -> b: #edge",
    "hash-color-short": "a.style.fill: #abc\na.style.stroke: #a1b2c3",
    "hash-color-8": "a.style.fill: #aabbcc80",
    "ampersand-name": "R&D -> QA\nR&D.style.fill: red",
    "punct-names": "a+b -> c@d\ne!f: x\ng%h -> i^j",
    "punct-label": "a: what? yes! 50% off (now)\na -> b: 1 + 1 = 2",
    "var-keyword-names": "vars: {style: red; label: hi; shape: circle; near: n; layers: L}\na: ${label} {style.fill: ${style}}\nb: ${layers}",
    "var-hash": "vars: {c: #f0f}\na.style.fill: ${c}",
    "nested-named-layers": "a: {layers: x; scenarios: y; steps: z}\na.layers -> a.steps",
    "nested-named-layers-map": "a: {layers: {b}}\n",
    "reserved-upper-style": "service.STYLE: notes\napi -> service.STYLE",
    "reserved-quoted-style": "service.\"STYLE\": notes\napi -> service.\"STYLE\"",
    "reserved-upper-label": "a: {LABEL: hi; SHAPE: circle}\n",
    "reserved-mixed-case": "a.Style.Fill: red\na.Shape: hexagon",
    "interp-unit": "vars: {unit: px}\na: 10${unit}\nb: ${unit}10",
    "undirected-single-dash": "a - b",
    "undirected-ok": "a -- b",
    "fence-mismatch": "a: |md\n  # x\n||",
    "fence-mismatch-2": "a: ||md\n  # x\n|",
    "fence-ok-triple": "a: |||md\n  ``` x ```\n|||",
    "bad-index": "a -> b\n(a -> b)[x].style.fill: red",
    "bad-index-neg": "a -> b\n(a -> b)[-1].style.fill: red",
    "bad-group": "(a b) -> c",
    "bad-filter": "*: {&bogus: x}\na",
    "invalid-path": "a..b",
    "relaxed-colon-label": "a: http://x.y/z?q=1\nb: 12:30",
    "relaxed-semicolon": "a: x; b: y; a -> b",
    "relaxed-unicode": "café -> naïve: résumé\n日本 -> 中文",
    "relaxed-number-names": "1 -> 2.5 -> 3e4",
    "relaxed-glob-like": "a*b: star\nc -> a*b",
    "label-trailing-hash": "a: value # comment?\nb: value#nocomment",
    "dollar-brace-escape": "a: \\${notvar}\nvars: {x: 1}\nb: ${x}",
    "keyword-label-value": "a: style\nb: label\nc: shape",
    "spread-later-wins": "vars: {m: {fill: red}}\na.style: {...${m}; fill: blue}",
    "spread-earlier": "vars: {m: {fill: red}}\na.style: {fill: blue; ...${m}}",
    "markdown-var": "vars: {n: World; url: https://e.com}\nm: |md\n  Hello ${n} [link](${url} \"${n}\")\n|",
    "markdown-var-escape": "vars: {n: World}\nm: |md\n  \\${n} and ${n}\n|",
    "cyclic-var": "vars: {a: ${b}; b: ${a}}\nx: ${a}",
    "forward-ref": "x: ${later}\nvars: {later: ok}",
    "step-after-scalar": "steps: {a: 1; b: {x}}",
    "dotted-step": "a\nsteps.b.c",
    "dotted-scenario-inherit": "a -> b\nscenarios.s.c\nscenarios.s.a.style.fill: red",
    "array-spread": "vars: {l: [a; b]}\nx.class: [...${l}; c]\nclasses: {a: {style.fill: red}; b: {}; c: {}}",
    "class-list-var": "vars: {cs: [r]}\nclasses: {r: {style.fill: red}}\nx.class: ${cs}",
    "edge-filter-label": "a: A\nb: B\na -> b\n(* -> *)[*]: {&src.label: A; style.stroke: red}",
    "root-named-shape": "root: {x}\n**: {&level: 1; style.fill: red}",
}
GLOBS = {
    "scenarios-star-fill": "a -> b\nscenarios: {s1: {c}; s2: {d}\n  *.style.fill: red\n}",
    "scenarios-dstar-fill": "a -> b\nscenarios: {s1: {c}; s2: {d}\n  **.style.fill: red\n}",
    "layers-glob-once": "layers: {l1: {x}; l2: {y}}\nlayers.*.z: added\n",
    "steps-glob": "a\nsteps: {s1: {b}; s2: {c}}\nsteps.*.a.style.fill: blue",
    "boards-glob-root": "*.style.stroke: red\na -> b\nlayers: {l: {c -> d}}",
    "dstar-into-boards": "**.style.fill: \"#eef\"\na: {b}\nlayers: {l: {c: {d}}}",
    "glob-edge-same-board": "layers: {l1: {a; b}; l2: {a; c}}\nlayers.*: {* -> hub}",
    "imported-board-glob": "layers: {imp: @lib}\nlayers.*.style.fill: red",
    "dotted-board-glob": "scenarios.\"a.b\": {x}\nscenarios.*.x.style.fill: red",
    "recursive-edge-all": "a: {b -> c}\nd -> a.b\n(** -> **)[*].style.stroke: red",
    "recursive-edge-scoped": "a: {b -> c; x: {y -> z}}\n(a.** -> a.**)[*].style.stroke-dash: 3",
    "recursive-edge-into-layers": "a -> b\nlayers: {l: {c -> d}}\n(** -> **)[*].style.stroke: blue",
    "recursive-edge-filter": "a: {b -> c: x}\nd -> e: y\n(** -> **)[*]: {&label: x; style.stroke: red}",
    "recursive-edge-label": "x: {a -> b; c -> d}\n(x.** -> x.**)[*].label: L",
    "edge-glob-no-match": "a\n(a.* -> a.*)[*].style.stroke: red",
    "edge-glob-create": "a: {x; y}\na.* -> hub",
    "glob-filter-var": "vars: {s: circle}\na: {shape: circle}\nb\n*: {&shape: ${s}; style.fill: red}",
    "glob-steps-scoped": "a\nsteps: {s1: {b}; s2: {*.style.fill: red}}",
    "glob-class": "classes: {c: {style.fill: red}}\na; b\n*.class: c\nlayers: {l: {z}}",
    "glob-nested-scenarios": "scenarios: {s: {scenarios: {t: {q}}}}\nscenarios.**.q.style.fill: red",
}


def syntax_cases():
    out = []
    for name, src in SYNTAX.items():
        out.append(case("syntax", f"{name}-svg", src + "\n"))
        out.append(case("syntax", f"{name}-fmt", argv=["fmt", "-"], stdin=(src + "\n").encode()))
        out.append(case("syntax", f"{name}-validate", src + "\n", argv=["validate", "input.d2"]))
    return out


def globs_cases():
    out = []
    for name, src in GLOBS.items():
        out.append(case("globs", f"{name}-svg", src + "\n", files={"lib.d2": "m -> n\n"}))
        out.append(case("globs", f"{name}-txt", src + "\n", [], "txt", files={"lib.d2": "m -> n\n"}))
    return out


# ---------------------------------------------------------------- protocol sessions

LSP_DOC = """vars: {c: red}
x: Ex {style.fill: ${c}}
x -> y: hi
y.style.fill: "#ff0000"
lib: @lib
layers: {
  l: {z -> x}
}
"""
LSP_LIB = "k: from lib\nk -> j\n"


def pos(text, needle, offset=0, nth=0):
    i = -1
    for _ in range(nth + 1):
        i = text.index(needle, i + 1)
    i += offset
    line = text.count("\n", 0, i)
    return {"line": line, "character": i - (text.rfind("\n", 0, i) + 1)}


def lsp_sessions():
    uri = "file://{root}/main.d2"
    lib_uri = "file://{root}/lib.d2"
    init = {"method": "initialize", "params": {"processId": None, "rootUri": "file://{root}",
                                                 "capabilities": {"workspace": {"workspaceEdit": {"documentChanges": True}},
                                                                  "textDocument": {"hover": {"contentFormat": ["markdown", "plaintext"]}}}}}
    opened = {"method": "textDocument/didOpen", "params": {"textDocument": {"uri": uri, "languageId": "d2", "version": 1, "text": LSP_DOC}}, "notify": True, "wait": 1.5}
    td = {"textDocument": {"uri": uri}}

    def req(method, **params):
        return {"method": method, "params": {**td, **params}}
    sessions = {}
    sessions["lifecycle"] = [req("textDocument/hover", position={"line": 0, "character": 0}), init, init,
                             {"method": "initialized", "params": {}, "notify": True},
                             req("textDocument/hover", position={"line": 0, "character": 0}),
                             {"method": "textDocument/codeAction", "params": {**td}}, {"method": "bogus/method", "params": {}},
                             opened, req("textDocument/hover", position={"line": -1, "character": 0}),
                             {"method": "textDocument/hover", "params": {"textDocument": {"uri": "file:///nope.d2"}, "position": {"line": 0, "character": 0}}},
                             {"method": "textDocument/hover", "params": "notanobject"},
                             {"method": "shutdown"}, req("textDocument/hover", position={"line": 0, "character": 0}),
                             {"method": "exit", "notify": True}]
    methods = [
        req("textDocument/formatting", options={"tabSize": 2, "insertSpaces": True}),
        req("textDocument/documentFormatting", options={"tabSize": 2, "insertSpaces": True}),
        req("textDocument/completion", position=pos(LSP_DOC, "style.fill", 6)),
        req("textDocument/completion", position=pos(LSP_DOC, "x -> y", 5)),
        req("textDocument/completion", position={"line": 8, "character": 0}),
        req("textDocument/hover", position=pos(LSP_DOC, "style", 1)),
        req("textDocument/hover", position=pos(LSP_DOC, "x -> y")),
        req("textDocument/hover", position=pos(LSP_DOC, "${c}", 2)),
        req("textDocument/documentSymbol"), req("textDocument/foldingRange"), req("textDocument/documentLink"),
        req("textDocument/documentColor"),
        req("textDocument/colorPresentation", color={"red": 1, "green": 0, "blue": 0, "alpha": 1},
            range={"start": pos(LSP_DOC, "\"#ff0000\""), "end": pos(LSP_DOC, "\"#ff0000\"", 9)}),
        req("textDocument/definition", position=pos(LSP_DOC, "y", 0, 0)),
        req("textDocument/definition", position=pos(LSP_DOC, "x", 0, 2)),
        req("textDocument/definition", position=pos(LSP_DOC, "${c}", 2)),
        req("textDocument/references", position=pos(LSP_DOC, "x"), context={"includeDeclaration": True}),
        req("textDocument/references", position=pos(LSP_DOC, "x"), context={"includeDeclaration": False}),
        req("textDocument/prepareRename", position=pos(LSP_DOC, "x")),
        req("textDocument/prepareRename", position=pos(LSP_DOC, "style", 1)),
        req("textDocument/rename", position=pos(LSP_DOC, "x"), newName="x2"),
        req("textDocument/rename", position=pos(LSP_DOC, "y", 0, 0), newName="bad name -> z"),
        req("textDocument/rename", position=pos(LSP_DOC, "c:"), newName="color"),
    ]
    lib_open = {"method": "textDocument/didOpen", "params": {"textDocument": {"uri": lib_uri, "languageId": "d2", "version": 1, "text": LSP_LIB}}, "notify": True, "wait": 1.0}
    base = [init, {"method": "initialized", "params": {}, "notify": True}, opened]
    for i, m in enumerate(methods):
        sessions[f"m{i:02d}-{m['method'].split('/')[-1]}"] = [*base, m, {"method": "shutdown"}, {"method": "exit", "notify": True}]
    sessions["all-methods"] = [*base, lib_open, *methods, {"method": "shutdown"}, {"method": "exit", "notify": True}]
    bad = "x -> {\ny: ${missing}\n"
    sessions["diagnostics"] = [*base,
                               {"method": "textDocument/didChange", "params": {"textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": bad}]}, "notify": True, "wait": 2.0},
                               {"method": "textDocument/didChange", "params": {"textDocument": {"uri": uri, "version": 3},
                                "contentChanges": [{"range": {"start": {"line": 0, "character": 5}, "end": {"line": 0, "character": 6}}, "text": "z"}]}, "notify": True, "wait": 2.0},
                               req("textDocument/documentSymbol"),
                               {"method": "textDocument/didClose", "params": td, "notify": True, "wait": 1.0},
                               req("textDocument/hover", position={"line": 0, "character": 0}),
                               {"method": "shutdown"}, {"method": "exit", "notify": True}]
    sessions["cross-file-rename"] = [*base, lib_open,
                                     {"method": "textDocument/rename", "params": {"textDocument": {"uri": lib_uri}, "position": {"line": 0, "character": 0}, "newName": "k2"}},
                                     {"method": "textDocument/references", "params": {"textDocument": {"uri": lib_uri}, "position": {"line": 0, "character": 0}, "context": {"includeDeclaration": True}}},
                                     {"method": "textDocument/definition", "params": {"textDocument": {"uri": uri}, "position": pos(LSP_DOC, "@lib", 1)}},
                                     {"method": "shutdown"}, {"method": "exit", "notify": True}]
    # Every method at every line's start, first token, middle, end and past the end.
    positions = []
    for line, text in enumerate(LSP_DOC.split("\n")):
        indent = len(text) - len(text.lstrip())
        positions += [{"line": line, "character": c} for c in sorted({0, indent, len(text) // 2, len(text), len(text) + 3})]
    positions.append({"line": LSP_DOC.count("\n") + 5, "character": 0})
    for method, extra in (("hover", {}), ("definition", {}), ("completion", {}), ("prepareRename", {}),
                          ("references", {"context": {"includeDeclaration": True}}), ("rename", {"newName": "q"})):
        sessions[f"positions-{method}"] = [*base, *(req(f"textDocument/{method}", position=p, **extra) for p in positions),
                                           {"method": "shutdown"}, {"method": "exit", "notify": True}]
    return sessions


# Cursor documents for lspx: "¦" marks the request position. Inputs are taken from
# d2lsp/lspserver/{navigation,rename,near,variable_definition,analysis}_test.go
# at v0.10.0, plus boards, globs, imports and non-BMP text.
LSPX_DOCS = {
    "def-shape": "x\ny\nx¦ -> y",
    "def-nested": "a: {b}\na.b¦ -> c",
    "def-parent": "y\na: {x -> _.y¦}",
    "def-parent-marker": "y\na: {x -> ¦_.y}",
    "def-class": "classes: {service: {shape: page}}\nx.class: serv¦ice",
    "def-class-array": "classes: {a: {}; b: {}}\nx.class: [a; ¦b]",
    "def-variable": "vars: {env: prod}\nx: ${e¦nv}",
    "def-nested-variable": "vars: {a: {b: value}}\nx: ${a.¦b}",
    "def-partial": "x\nbroken: @missing\nx¦ -> y",
    "def-keyword": "x.sh¦ape: diamond",
    "def-class-in-board": "classes: {svc: {}}\nlayers: {detail: {\n  classes: {svc: {}}\n  x.class: s¦vc\n}}",
    "def-variable-in-board": "vars: {env: root}\nlayers: {detail: {\n  vars: {env: board}\n  x: ${e¦nv}\n}}",
    "def-imported": "...@other\ns¦ervice -> client",
    "def-import": "...@ot¦her\nservice -> client",
    "var-nested": "vars.one: root\nbox: {vars.one: local; x: ${o¦ne}}",
    "var-dotted": "vars.one: root\nbox.vars.one: local\nbox.child.x: ${o¦ne}",
    "var-edge-label": "vars.one: root\nbox: {vars.one: local; a -> b: ${o¦ne}}",
    "var-extend-outer": "vars.one: root\nbox.vars.one: \"${o¦ne}-local\"",
    "var-array": "vars.one: root\nbox: {vars.one: local; a.tooltip: [${o¦ne}]}",
    "var-board": "vars.one: root\nscenarios.s: {vars.one: board; box: {vars.one: local; x: ${o¦ne}}}",
    "var-path": "vars.db.host: outer\nbox.vars.db.host: local\nbox.x: ${db.h¦ost}",
    "var-spread": "vars.template: {a}\nbox: {vars.template: {b}; ...${tem¦plate}}",
    "var-exact-spelling": "vars.style: root\nbox: {vars.\"style\": local; x: ${st¦yle}}",
    "var-quoted-spelling": "vars.\"style\": root\nbox: {vars.style: local; x: ${\"st¦yle\"}}",
    "var-local-fallback": "box: {vars.style: local; x: ${\"st¦yle\"}}",
    "refs-scopes": "x¦\nx.a\na.x\nx -> y",
    "refs-case": "API -> db\na¦pi.shape: hexagon",
    "refs-glob": "a¦\n*.style.fill: red",
    "refs-glob-cursor": "a\n¦*.style.fill: red",
    "refs-scenario-copies": "a¦ -> b\nscenarios: {bright: {\n  a.style.fill: red\n}}",
    "refs-edge": "a -¦> b\n(a -> b)[0].style.stroke: red",
    "refs-steps": "a¦ -> b\nsteps: {1: {a.style.fill: red}; 2: {a -> c}}",
    "hover-shape": "cluster: {orders: Orders {shape: cylinder}}\ncluster.or¦ders -> api",
    "hover-broken": "¦]\n{\n(a ->)[:\n[",
    "hover-variable": "vars: {e¦nv: prod}",
    "hover-class": "classes: {s¦vc: {shape: page}}",
    "hover-board": "layers: {det¦ail: {a}}",
    "hover-label-attr": "a: {label: Alpha; shape: circle}\na¦ -> b",
    "near-nested": "¦a\nnote: {near: a}",
    "near-forward": "note.near: ¦a\na",
    "near-path-prefix": "notes.a\ntext.near: no¦tes.a",
    "near-scoped": "a\nbox.a\nbox.note.near: ¦a",
    "near-board-keyword": "box.steps\nnote.near: box.st¦eps",
    "near-class": "¦a\nclasses: {p: {near: a}}\nnote.class: p",
    "near-block-prefix": "a.z\nnote.near: | ¦a.z |",
    "near-block-leaf": "a.z\nnote.near: |\n  a.¦z\n|",
    "near-folded-prefix": "a.z\nnote.near: ¦a.\\\n  z",
    "near-folded-leaf": "a.z\nnote.near: a.\\\n  ¦z",
    "near-escaped": "a.\"z#\".c\nnote.near: 'a.z\\#.c¦'",
    "near-quoted": "a\nnote.near: \"¦a\"",
    "near-attribute": "¦right\nnote.icon.near: right\nnote.label.near: right",
    "near-board": "a\nlayers.child: {a; note.near: ¦a}",
    "near-constant": "¦server\nnote.near: top-left",
    "near-constant-var": "¦server\nvars.corner: top-left\nnote.near: ${corner}",
    "near-constant-scenario": "¦server\nscenarios.one: {note.near: top-left}",
    "near-computed": "vars.t: a\n¦a\nnote.near: ${t}",
    "rename-taken": "¦a\ntaken\nb: {a}",
    "rename-removed": "¦a\nzz: null\na -> b",
    "rename-suspended": "¦a\nb: {zz: suspend}",
    "rename-keyword-shape": "¦x -> y\ny.style: {fill: red}",
    "nonbmp": "日本😀: {label: 😀}\n日本😀 -> ¦b\nb.style.fill: \"#00ff00\"",
    "nonbmp-cursor": "😀😀 -> b\n😀¦😀.style.stroke: blue",
    "colors": "x.style.fill: red\ny.style: {stroke: \"#0000ff\"; font-color: 'rgb(255 0 0 / 50%)'}\nz.style.fill: ${c}\n¦w.style.fill: notacolor",
    "glob-board": "a\n**.style.fill: red\nlayers: {l: {¦a}}",
    "escaped-key": "a\\.b¦ -> c",
    "quoted-key": "\"a b\"¦ -> c",
    "selective-import": "x: @other.service\n¦service -> client",
}
LSPX_OTHER = "# exported shapes\nservice: Service\n"


def lspx_sessions():
    uri = "file://{root}/main.d2"
    init = {"method": "initialize", "params": {"processId": None, "rootUri": "file://{root}",
                                                 "capabilities": {"workspace": {"workspaceEdit": {"documentChanges": True}},
                                                                  "textDocument": {"hover": {"contentFormat": ["markdown", "plaintext"]}}}}}
    sessions = {}
    for name, marked in LSPX_DOCS.items():
        before, _, after = marked.partition("¦")
        text = before + after
        line = before.count("\n")
        col = len(before[before.rfind("\n") + 1:].encode("utf-16-le")) // 2
        p = {"line": line, "character": col}
        td = {"textDocument": {"uri": uri}}
        opened = {"method": "textDocument/didOpen", "params": {"textDocument": {"uri": uri, "languageId": "d2", "version": 1, "text": text}},
                  "notify": True, "wait": 0.5}
        reqs = [
            {"method": "textDocument/hover", "params": {**td, "position": p}},
            {"method": "textDocument/definition", "params": {**td, "position": p}},
            {"method": "textDocument/references", "params": {**td, "position": p, "context": {"includeDeclaration": True}}},
            {"method": "textDocument/references", "params": {**td, "position": p, "context": {"includeDeclaration": False}}},
            {"method": "textDocument/prepareRename", "params": {**td, "position": p}},
            {"method": "textDocument/rename", "params": {**td, "position": p, "newName": "zz"}},
            {"method": "textDocument/rename", "params": {**td, "position": p, "newName": "taken"}},
            {"method": "textDocument/rename", "params": {**td, "position": p, "newName": "style"}},
            {"method": "textDocument/documentColor", "params": td},
            {"method": "textDocument/completion", "params": {**td, "position": p}},
        ]
        sessions[name] = (text, [init, {"method": "initialized", "params": {}, "notify": True}, opened, *reqs,
                                 {"method": "shutdown"}, {"method": "exit", "notify": True}])
    # -32602 parameter decoding (Go encoding/json messages) and the plain changes edit.
    td = {"textDocument": {"uri": uri}}
    bad = [
        {"method": "textDocument/hover", "params": {**td, "position": {"line": "a", "character": 0}}},
        {"method": "textDocument/hover", "params": {"textDocument": {"uri": 5}, "position": {"line": 0, "character": 0}}},
        {"method": "textDocument/hover", "params": {"textDocument": "x"}},
        {"method": "textDocument/hover", "params": {"TextDocument": {"URI": uri}, "Position": {"Line": 1.5, "character": 0}}},
        {"method": "textDocument/references", "params": {**td, "position": {"line": 0, "character": 0}, "context": {"includeDeclaration": "yes"}}},
        {"method": "textDocument/references", "params": {**td, "position": {"line": 0, "character": 0}, "context": 3}},
        {"method": "textDocument/rename", "params": {**td, "position": {"line": 0, "character": 0}, "newName": 3}},
        {"method": "textDocument/rename", "params": {**td, "position": {"line": 0, "character": 0}, "newName": ""}},
        {"method": "textDocument/rename", "params": {**td, "position": {"line": 0, "character": 0}, "newName": "a\nb"}},
        {"method": "textDocument/rename", "params": {**td, "position": {"line": 0, "character": 0}, "newName": "_"}},
        {"method": "textDocument/rename", "params": {**td, "position": {"line": 0, "character": 0}, "newName": "NuLl"}},
        {"method": "textDocument/rename", "params": {**td, "position": {"line": 0, "character": 0}, "newName": "a.\"b\""}},
        {"method": "textDocument/rename", "params": {**td, "position": {"line": 0, "character": 0}, "newName": "$"}},
        {"method": "textDocument/documentColor"},
        {"method": "textDocument/definition", "params": None},
    ]
    text = "x -> y\n"
    opened = {"method": "textDocument/didOpen", "params": {"textDocument": {"uri": uri, "languageId": "d2", "version": 1, "text": text}},
              "notify": True, "wait": 0.5}
    plain = {"method": "initialize", "params": {"capabilities": {}}}
    sessions["params"] = (text, [init, {"method": "initialized", "params": {}, "notify": True}, opened, *bad,
                                 {"method": "shutdown"}, {"method": "exit", "notify": True}])
    sessions["plain-changes"] = (text, [plain, {"method": "initialized", "params": {}, "notify": True}, opened,
                                        {"method": "textDocument/rename", "params": {**td, "position": {"line": 0, "character": 0}, "newName": "q"}},
                                        {"method": "textDocument/hover", "params": {**td, "position": {"line": 0, "character": 0}}},
                                        {"method": "shutdown"}, {"method": "exit", "notify": True}])
    return sessions


def lspx_cases():
    return [case("lspx", name, text, files={"main.d2": text, "other.d2": LSPX_OTHER}, argv=["lsp"], kind="lsp", session=s)
            for name, (text, s) in lspx_sessions().items()]

def mcp_sessions():
    init = {"method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "sweep", "version": "0"}}}
    base = [init, {"method": "notifications/initialized", "params": {}, "notify": True}]

    def call(name, **arguments):
        return {"method": "tools/call", "params": {"name": name, "arguments": arguments}}
    src = "a -> b: hi\nc: {d}\nlayers: {l: {x -> y}}\n"
    calls = {
        "tools-list": {"method": "tools/list", "params": {}},
        "resources-list": {"method": "resources/list", "params": {}},
        "resources-read": {"method": "resources/read", "params": {"uri": "ui://d2/viewer"}},
        "resources-read-bad": {"method": "resources/read", "params": {"uri": "ui://d2/bogus"}},
        "prompts-list": {"method": "prompts/list", "params": {}},
        "ping": {"method": "ping", "params": {}},
        "guide-default": call("guide"), "guide-core": call("guide", topic="core"), "guide-reference": call("guide", topic="reference"),
        "guide-bad": call("guide", topic="bogus"), "guide-extra": call("guide", extra=1),
        "check-ok": call("check", source=src), "check-err": call("check", source="a -> {\nb: ${nope}\n"),
        "check-fmt": call("check", source="a->b:   x\n", fmt=True), "check-both": call("check", source="a", path="x.d2"),
        "check-none": call("check"), "check-path-noroot": call("check", path="input.d2"),
        "render-svg": call("render", source=src, format="svg"), "render-txt": call("render", source=src, format="txt"),
        "render-png": call("render", source=src), "render-png-small": call("render", source=src, max_dimension=300),
        "render-png-bad-dim": call("render", source=src, max_dimension=10),
        "render-elk": call("render", source=src, format="svg", layout="elk"), "render-tala": call("render", source=src, format="txt", layout="tala"),
        "render-theme": call("render", source=src, format="svg", theme=200, sketch=True),
        "render-target": call("render", source=src, format="svg", target="layers.l"),
        "render-target-bad": call("render", source=src, format="svg", target="layers.nope"),
        "render-err": call("render", source="a -> {\n", format="svg"), "render-bad-format": call("render", source=src, format="gif"),
        "render-appendix": call("render", source="a: {tooltip: t; link: https://e.com}\n", format="svg"),
        "unknown-tool": call("bogus"),
    }
    sessions = {name: [*base, c] for name, c in calls.items()}
    sessions["all"] = [*base, *calls.values()]
    sessions["noui-list"] = [*base, calls["tools-list"], calls["resources-list"]]
    sessions["root-path"] = [*base, call("check", path="input.d2"), call("render", path="input.d2", format="svg"),
                             call("render", path="../outside.d2", format="txt"), call("check", path="/etc/passwd")]
    sessions["before-init"] = [calls["tools-list"], *base, calls["ping"]]
    return sessions


def lsp_cases():
    return [case("lsp", name, LSP_DOC, files={"main.d2": LSP_DOC, "lib.d2": LSP_LIB}, argv=["lsp"], kind="lsp", session=s)
            for name, s in lsp_sessions().items()]


def mcp_cases():
    out = []
    for name, s in mcp_sessions().items():
        argv = ["mcp"]
        if name == "noui-list":
            argv.append("--no-ui")
        if name == "root-path":
            argv.append("--root=.")
        out.append(case("mcp", name, "a -> b\n", argv=argv, kind="mcp", session=s))
    return out


# ---------------------------------------------------------------- generators

NAMED = ["red", "blue", "green", "orange", "purple", "teal", "gold", "navy"]
HEXES = ["\"#f0a\"", "\"#33cc99\"", "\"#123456\"", "\"#abcdef\"", "\"#fff\"", "\"#000000\""]
GRADS = ["\"linear-gradient(#f00, #00f)\"", "\"linear-gradient(#0f0, #ff0)\"", "\"linear-gradient(45deg, red, blue)\"",
         "\"radial-gradient(#fff, #000)\"", "\"linear-gradient(#f00, #0f0, #00f)\""]
SHAPES = ["rectangle", "circle", "oval", "hexagon", "cylinder", "diamond", "cloud", "person", "queue", "page"]


def anim_value(rng, prop):
    if prop in ("width", "height"):
        return str(rng.choice([60, 90, 120, 180, 240]))
    if prop == "style.opacity":
        return rng.choice(["0", "0.25", "0.5", "1"])
    if prop == "style.stroke-width":
        return rng.choice(["1", "2", "0.5", "1.5", "4", "8"])
    if prop == "style.font-size":
        return str(rng.choice([10, 14, 18, 24, 32]))
    if prop == "style.border-radius":
        return str(rng.choice([0, 4, 12, 30]))
    if prop == "style.stroke-dash":
        return str(rng.choice([0, 2, 5, 8]))
    if prop in ("style.fill", "style.stroke", "style.font-color"):
        pool = NAMED + HEXES + (GRADS if prop != "style.font-color" else [])
        return rng.choice(pool)
    if prop in ("style.bold", "style.italic", "style.underline", "style.shadow", "style.3d", "style.multiple"):
        return rng.choice(["true", "false"])
    raise KeyError(prop)


ANIM_NODE_PROPS = ["width", "height", "style.opacity", "style.stroke-width", "style.font-size", "style.border-radius",
                   "style.stroke-dash", "style.fill", "style.fill", "style.stroke", "style.font-color", "style.bold",
                   "style.italic", "style.underline", "style.shadow"]
ANIM_EDGE_PROPS = ["style.stroke", "style.stroke-width", "style.stroke-dash", "style.opacity", "style.font-color"]


def anim_case(rng, i):
    n = rng.randint(2, 4)
    nodes = [f"n{j}" for j in range(n)]
    lines = []
    if rng.random() < 0.3:
        lines.append("vars: {k: 10}")
    for j, node in enumerate(nodes):
        lines.append(f"{node}: {'${k} units' if j == 0 and lines and lines[0].startswith('vars') else 'Node ' + str(j)} {{shape: {rng.choice(SHAPES[:6])}}}")
    edges = []
    for j in range(rng.randint(1, 3)):
        a, b = rng.sample(nodes, 2)
        edges.append(f"({a} -> {b})[0]")
        lines.append(f"{a} -> {b}: e{j}")
    lines.append("steps: {")
    for s in range(rng.randint(2, 3)):
        lines.append(f"  s{s}: {{")
        for _ in range(rng.randint(1, 3)):
            r = rng.random()
            if r < 0.6:
                prop = rng.choice(ANIM_NODE_PROPS)
                lines.append(f"    {rng.choice(nodes)}.{prop}: {anim_value(rng, prop)}")
            elif r < 0.8 and edges:
                prop = rng.choice(ANIM_EDGE_PROPS)
                lines.append(f"    {rng.choice(edges)}.{prop}: {anim_value(rng, prop)}")
            elif r < 0.9 and lines[0].startswith("vars"):
                lines.append(f"    vars.k: {rng.choice([0, 5, 25, 100, 2.5])}")
            else:
                lines.append(f"    {rng.choice(nodes)}.label: changed {s}")
        lines.append("  }")
    lines.append("}")
    duration = rng.choice(["0", "150", "600"])
    interval = rng.choice(["400", "1000"])
    route = rng.choice(["flag", "flag", "config"])
    layout = rng.choices(["dagre", "elk", "tala"], [6, 2, 2])[0]
    fmt = rng.choices(["svg", "gif"], [85, 15])[0]
    args = [f"--layout={layout}"]
    if rng.random() < 0.2:
        args.append("--sketch")
    src = "\n".join(lines) + "\n"
    if route == "flag":
        args += [f"--animate-interval={interval}", f"--animate-duration={duration}"]
    else:
        src = f"vars: {{d2-config: {{animate-interval: {interval}; animate-duration: {duration}}}}}\n" + src
    return case("anim", f"anim-{i:03d}-{layout}-{route}-{fmt}", src, args, fmt)


EDGE_STYLE = [("style.stroke-dash", ["3", "6", "0"]), ("style.stroke-width", ["1", "2", "0.5", "6", "1.5"]),
              ("style.stroke", ["\"linear-gradient(#f00, #00f)\"", "transparent", "red", "\"radial-gradient(#0f0, #00f)\""]),
              ("style.animated", ["true"]), ("style.opacity", ["0.5", "0"]),
              ("target-arrowhead.shape", ["diamond", "circle", "triangle", "cf-many", "box"]),
              ("source-arrowhead.shape", ["arrow", "cross"])]


def crossing_case(rng, i):
    mode = rng.choice(["grid", "grid", "dag"])
    lines = []
    if mode == "grid":
        k = rng.choice([3, 4])
        lines.append(f"grid-columns: {k}")
        lines.append(f"grid-gap: {rng.choice([20, 40, 80])}")
        cells = [f"c{j}" for j in range(k * k)]
        lines += cells
        pairs = [(cells[0], cells[-1]), (cells[k - 1], cells[k * (k - 1)])]
        for _ in range(rng.randint(1, 4)):
            pairs.append(tuple(rng.sample(cells, 2)))
    else:
        nodes = [f"v{j}" for j in range(rng.randint(5, 9))]
        lines += nodes
        pairs = [tuple(rng.sample(nodes, 2)) for _ in range(rng.randint(5, 10))]
    for j, (a, b) in enumerate(pairs):
        styles = []
        for key, values in rng.sample(EDGE_STYLE, rng.randint(0, 3)):
            styles.append(f"{key}: {rng.choice(values)}")
        label = f": l{j}" if rng.random() < 0.3 else (":" if styles else "")
        body = f" {{{'; '.join(styles)}}}" if styles else ""
        lines.append(f"{a} -> {b}{label}{body}")
    if rng.random() < 0.2:
        lines.append("*.style.fill: transparent")
    layout = rng.choices(["dagre", "elk", "tala"], [5, 3, 2])[0]
    fmt = rng.choices(["svg", "png", "pdf"], [70, 20, 10])[0]
    args = [f"--layout={layout}"]
    if rng.random() < 0.3:
        args.append("--sketch")
    if rng.random() < 0.15:
        args.append("--theme=200")
    return case("crossings", f"cross-{i:03d}-{mode}-{layout}-{fmt}", "\n".join(lines) + "\n", args, fmt)


def motion_case(rng, i):
    kind = rng.choice(["grid", "grid", "tala", "tala-sql", "tala-seq"])
    lines = []
    if kind == "grid":
        cells = [f"g{j}" for j in range(rng.randint(3, 7))]
        lines.append(f"grid: {{grid-columns: {rng.choice([2, 3])}; {'; '.join(cells)}}}")
        lines.append("steps: {")
        for s in range(rng.randint(2, 3)):
            ops = []
            for _ in range(rng.randint(1, 2)):
                r = rng.random()
                if r < 0.3:
                    ops.append(f"grid.grid-columns: {rng.choice([1, 2, 3, 4])}")
                elif r < 0.5:
                    ops.append(f"grid.grid-rows: {rng.choice([1, 2, 3])}")
                elif r < 0.7:
                    ops.append(f"grid.n{s}: new {s}")
                elif r < 0.85:
                    ops.append(f"grid.{rng.choice(cells)}.width: {rng.choice([40, 120, 260])}")
                else:
                    ops.append(f"grid.{rng.choice(cells)}: null")
            lines.append(f"  s{s}: {{{'; '.join(ops)}}}")
        lines.append("}")
        layout = rng.choice(["dagre", "elk", "tala"])
    elif kind == "tala":
        lines += ["c: {a; b}", "d: {e}", "a -> b", "c -> d"]
        lines.append("steps: {")
        for s in range(rng.randint(2, 3)):
            op = rng.choice([f"c.a -> d.e: new{s}", f"d.x{s}: added", "c.b: null", f"f{s} -> c", "d.e.style.fill: red",
                             "(c.a -> c.b)[0]: null", f"c.a -> c.b: second{s}"])
            lines.append(f"  s{s}: {{{op}}}")
        lines.append("}")
        layout = "tala"
    elif kind == "tala-sql":
        lines += ["t: {shape: sql_table; id: int; name: text}", "u: {shape: sql_table; id: int}", "t.id -> u.id"]
        lines.append("steps: {")
        for s in range(rng.randint(2, 3)):
            op = rng.choice([f"t.col{s}: varchar", "t.name: null", f"u.ref{s}: int", "u.id -> t.name"])
            lines.append(f"  s{s}: {{{op}}}")
        lines.append("}")
        layout = "tala"
    else:
        lines += ["s: {shape: sequence_diagram; a; b; a -> b: one}"]
        lines.append("steps: {")
        for s in range(rng.randint(2, 3)):
            op = rng.choice([f"s.b -> s.a: back{s}", f"s.c{s}; s.a -> s.c{s}: m{s}", f"s.a -> s.b: again{s}"])
            lines.append(f"  s{s}: {{{op}}}")
        lines.append("}")
        layout = rng.choice(["tala", "dagre"])
    fmt = rng.choices(["svg", "gif"], [85, 15])[0]
    args = [f"--layout={layout}", f"--animate-interval={rng.choice([600, 1000])}", f"--animate-duration={rng.choice([0, 300, 500])}"]
    return case("motion", f"motion-{i:03d}-{kind}-{layout}-{fmt}", "\n".join(lines) + "\n", args, fmt)


def motion_export_case(rng, i):
    """A motion board exported as PPTX or GIF (motion_case draws SVG most of the time)."""
    c = motion_case(rng, i)
    fmt = rng.choice(["pptx", "gif"])
    argv = [*c["argv"][:-1], f"out.{fmt}"]
    name = c["name"].rsplit("-", 1)[0].replace("motion-", "motionx-", 1) + f"-{fmt}"
    return case("motion-export", name, c["files"]["input.d2"], argv=argv)


def boardglob_case(rng, i):
    lines = ["a -> b", "c: {d}"]
    kinds = ["layers", "scenarios", "steps"]
    for k in rng.sample(kinds, rng.randint(1, 3)):
        boards = []
        for j in range(rng.randint(1, 3)):
            name = rng.choice([f"{k[0]}{j}", f"\"{k[0]}.{j}\"", f"{k[0]}{j}"])
            inner = rng.choice(["x -> y", "a.style.fill: red", "z", "c.d -> e", f"{k}: {{inner: {{q}}}}"])
            boards.append(f"  {name}: {{{inner}}}")
        if rng.random() < 0.5:
            boards.append(rng.choice(["  *.style.fill: \"#ffe\"", "  **.style.fill: \"#eef\"", "  *.extra: added",
                                      "  *: {* -> hub}", "  **.style.stroke: red"]))
        lines.append(f"{k}: {{")
        lines += boards
        lines.append("}")
    for _ in range(rng.randint(1, 3)):
        lines.append(rng.choice(["*.style.stroke: purple", "**.style.font-color: red", "(* -> *)[*].style.stroke-dash: 3",
                                 "(** -> **)[*].style.stroke: green", "layers.*.style.fill: \"#fee\"", "scenarios.*.a.style.fill: blue",
                                 "steps.*.new: n", "*: {&shape: rectangle; style.border-radius: 8}", "**: {&level: 1; style.bold: true}",
                                 "layers.*: {lg: global}"]))
    fmt = rng.choices(["svg", "txt"], [80, 20])[0]
    args = ["--layout=" + rng.choices(["dagre", "elk", "tala"], [7, 2, 1])[0]]
    if rng.random() < 0.2 and fmt == "svg":
        args.append("--target=*")
    return case("boardglobs", f"bglob-{i:03d}-{fmt}", "\n".join(lines) + "\n", args, fmt)


GENERATORS = {"anim": anim_case, "crossings": crossing_case, "motion": motion_case, "motion-export": motion_export_case,
              "boardglobs": boardglob_case}
REGISTRIES = {"themes": themes_cases, "elk": elk_cases, "config": config_cases, "cli": cli_cases, "syntax": syntax_cases,
              "globs": globs_cases, "lsp": lsp_cases, "lspx": lspx_cases, "mcp": mcp_cases}


def all_cases(groups, seed, count):
    for g in groups:
        if g in REGISTRIES:
            yield from REGISTRIES[g]()
        elif g in GENERATORS:
            for i in range(count):
                yield GENERATORS[g](random.Random(f"{seed}:{g}:{i}"), i)
        else:
            raise SystemExit(f"unknown group {g}")


# ---------------------------------------------------------------- running

DURATION = re.compile(r"\b\d+(\.\d+)?(ns|µs|us|ms|s|m)\b")
# Log lines carry the wall clock: the release oracle ignores SOURCE_DATE_EPOCH for logs.
TIMESTAMP = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?Z")


# Multiboard exports stage into a randomly named sibling directory (d2cli/board_output.go).
STAGING = re.compile(r"\.d2-board-output-\d+")


def normalize(text, root):
    text = STAGING.sub(".d2-board-output-<n>", text.replace(str(root), "<dir>"))
    return DURATION.sub("<t>", TIMESTAMP.sub("<ts>", text))


def normalize_stdout(data, root):
    """Stdout bytes as compared: text log lines masked like stderr; binary output as written."""
    if data.startswith(b"%PDF-"):
        return pdfcanon.canonical(data)
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        return data
    if text.lstrip().startswith("<"):
        return data  # SVG and HTML bytes are compared as written
    return TIMESTAMP.sub("<ts>", text.replace(str(root), "<dir>")).encode()


def materialize(root, files):
    if root.exists():
        shutil.rmtree(root)
    root.mkdir(parents=True)
    for rel, content in files.items():
        p = root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(content if isinstance(content, bytes) else content.encode())


def inventory(root):
    out = {}
    for p in sorted(root.rglob("*")):
        if p.is_file():
            data = p.read_bytes()
            if p.suffix.lower() == ".pdf":
                data = pdfcanon.canonical(data)
            out[str(p.relative_to(root))] = hashlib.sha256(data).hexdigest()
    return out


def env_for(c, seed=None):
    env = {k: v for k, v in os.environ.items() if not k.startswith("D2_")}
    env.update({"SOURCE_DATE_EPOCH": EPOCH, "NO_COLOR": "1", **c["env"]})
    if seed is not None:
        env[mapseed.ENV] = str(seed)
    return env


def run_cli(binary, c, root, seed=None):
    materialize(root, c["files"])
    try:
        p = subprocess.run([str(binary), *c["argv"]], cwd=root, input=c["stdin"] or b"", capture_output=True,
                           timeout=TIMEOUT, env=env_for(c, seed))
    except subprocess.TimeoutExpired:
        return {"exit": "timeout"}
    files = inventory(root)
    result = {"exit": p.returncode, "stdout": hashlib.sha256(normalize_stdout(p.stdout, root)).hexdigest(),
              "stderr": normalize(p.stderr.decode("utf-8", "replace"), root), "files": files,
              "stdout_head": p.stdout[:300].decode("utf-8", "replace")}
    outs = [a for a in c["argv"] if a.startswith("out.")]
    if p.returncode == 0 and outs:
        target = root / outs[0]
        stem = root / outs[0].rsplit(".", 1)[0]
        if not ((target.is_file() and target.stat().st_size) or (stem.is_dir() and any(stem.rglob("*.*")))):
            result["invalid"] = True
    return result


def frame(msg):
    body = json.dumps(msg).encode()
    return b"Content-Length: %d\r\n\r\n" % len(body) + body


class Reader(threading.Thread):
    def __init__(self, stream, lsp):
        super().__init__(daemon=True)
        self.stream, self.lsp, self.messages, self.cond = stream, lsp, [], threading.Condition()

    def run(self):
        s = self.stream
        while True:
            try:
                if self.lsp:
                    length = None
                    while True:
                        line = s.readline()
                        if not line:
                            return
                        line = line.strip()
                        if not line:
                            break
                        if line.lower().startswith(b"content-length:"):
                            length = int(line.split(b":")[1])
                    body = s.read(length or 0)
                else:
                    body = s.readline()
                    if not body:
                        return
                    if not body.strip():
                        continue
                try:
                    msg = json.loads(body)
                except ValueError:
                    msg = {"unparsed": body.decode("utf-8", "replace")}
            except Exception as error:  # noqa: BLE001
                msg = {"reader_error": str(error)}
                with self.cond:
                    self.messages.append(msg); self.cond.notify_all()
                return
            with self.cond:
                self.messages.append(msg); self.cond.notify_all()

    def wait_id(self, ident, timeout):
        end = time.time() + timeout
        with self.cond:
            while not any(m.get("id") == ident and "method" not in m for m in self.messages):
                left = end - time.time()
                if left <= 0 or not self.is_alive():
                    return False
                self.cond.wait(left)
            return True


def subst(value, root):
    if isinstance(value, str):
        return value.replace("{root}", str(root))
    if isinstance(value, list):
        return [subst(v, root) for v in value]
    if isinstance(value, dict):
        return {k: subst(v, root) for k, v in value.items()}
    return value


def canonical(value, root):
    """Mask the working directory and hash large base64 payloads."""
    if isinstance(value, str):
        value = value.replace(str(root), "<dir>")
        return value if len(value) < 4096 else "sha256:" + hashlib.sha256(value.encode()).hexdigest()
    if isinstance(value, list):
        return [canonical(v, root) for v in value]
    if isinstance(value, dict):
        return {k: canonical(v, root) for k, v in value.items()}
    return value


def run_session(binary, c, root, seed=None):
    materialize(root, c["files"])
    lsp = c["kind"] == "lsp"
    try:
        p = subprocess.Popen([str(binary), *c["argv"]], cwd=root, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, env=env_for(c, seed))
    except OSError as error:
        return {"exit": f"spawn:{error}"}
    reader = Reader(p.stdout, lsp); reader.start()
    errbuf = []
    et = threading.Thread(target=lambda: errbuf.append(p.stderr.read()), daemon=True); et.start()
    ident, timeouts, sent = 0, [], []
    for step in c["session"]:
        msg = {"jsonrpc": "2.0", "method": step["method"]}
        if "params" in step:
            msg["params"] = subst(step["params"], root)
        if not step.get("notify"):
            ident += 1
            msg["id"] = ident
        try:
            p.stdin.write(frame(msg) if lsp else json.dumps(msg).encode() + b"\n"); p.stdin.flush()
        except (BrokenPipeError, OSError):
            timeouts.append(f"closed-before-{step['method']}")
            break
        sent.append((msg.get("id"), step["method"]))
        if "id" in msg:
            if not reader.wait_id(msg["id"], 60):
                timeouts.append(msg["id"])
        else:
            time.sleep(step.get("wait", 0.2))
    try:
        p.stdin.close()
    except OSError:
        pass
    try:
        code = p.wait(20)
    except subprocess.TimeoutExpired:
        p.kill(); code = "timeout-exit"
    reader.join(5); et.join(5)
    for stream in (p.stdout, p.stderr):
        stream.close()
    responses, diags, other = {}, {}, []
    for m in reader.messages:
        if "id" in m and "method" not in m:
            responses[str(m["id"])] = canonical({k: v for k, v in m.items() if k != "jsonrpc"}, root)
        elif m.get("method") == "textDocument/publishDiagnostics":
            diags[canonical(m["params"]["uri"], root)] = canonical(m["params"], root)
        else:
            other.append(canonical(m, root))
    methods = {str(i): name for i, name in sent if i is not None}
    return {"exit": code, "responses": responses, "diagnostics": diags, "other": sorted(json.dumps(o, sort_keys=True) for o in other),
            "timeouts": timeouts, "methods": methods,
            "stderr": normalize((errbuf[0] if errbuf else b"").decode("utf-8", "replace"), root)}


_ALIASES, _ALIAS_LOCK = {}, threading.Lock()


def as_d2(binary):
    """A `d2` symlink to binary, so help and usage text name the same program for Go and d2-rs."""
    binary = str(binary)
    with _ALIAS_LOCK:
        if binary not in _ALIASES:
            d = Path(tempfile.mkdtemp(prefix="d2-alias-"))
            (d / "d2").symlink_to(binary)
            _ALIASES[binary] = d / "d2"
        return _ALIASES[binary]


def run(binary, c, root, seed=None):
    return (run_session if c["kind"] in ("lsp", "mcp") else run_cli)(as_d2(binary), c, root, seed)


def key(r):
    if r.get("exit") in ("timeout", "timeout-exit") or isinstance(r.get("exit"), int) and r["exit"] < 0:
        return json.dumps(["unusable", r.get("exit")])
    return json.dumps({k: v for k, v in r.items() if k not in ("stdout_head", "methods")}, sort_keys=True)


def first_error(stderr):
    return next((l for l in stderr.splitlines() if "err" in l.lower()), "")


def classify(g, r):
    if r.get("exit") in ("timeout", "timeout-exit"):
        return "rust-timeout"
    if g.get("exit") in ("timeout", "timeout-exit"):
        return "go-timeout"
    if r.get("invalid"):
        return "rust-invalid-output"
    if "responses" in g:
        diffs = sorted({g["methods"].get(i, i) for i in set(g["responses"]) | set(r["responses"]) if g["responses"].get(i) != r["responses"].get(i)})
        if diffs:
            return "response-diff:" + ",".join(diffs)[:200]
        if g["diagnostics"] != r["diagnostics"]:
            return "diagnostics-diff"
        if g["other"] != r["other"]:
            return "notification-diff"
        if g["exit"] != r["exit"]:
            return "exit-diff"
        return "stderr-diff"
    if (g["exit"] == 0) != (r["exit"] == 0):
        return "exit-diff"
    if g["exit"] != r["exit"]:
        return "exit-code-diff"
    if g["exit"] and first_error(g["stderr"]) != first_error(r["stderr"]):
        return "error-diff"
    if g["files"] != r["files"]:
        return "output-diff"
    if g["stdout"] != r["stdout"]:
        return "stdout-diff"
    return "stderr-diff"


def check(job):
    c, opts, oracle, clock_oracle, registry, idx = job
    root = Path(opts.scratch) / f"c{idx:05d}" / "w"
    go = opts.go_clock if c["clock"] else opts.go
    g = run(go, c, root)
    r = run(opts.rust, c, root)
    kind = resolution = None
    if key(g) != key(r):
        g2 = run(go, c, root)
        ident = mapseed.identity(json.dumps(c["files"], sort_keys=True, default=str), [*c["argv"], json.dumps(c["env"], sort_keys=True)])
        known = registry.known(ident)
        orc = clock_oracle if c["clock"] else oracle
        seeded = lambda seed: key(run(orc.path, c, root, seed))  # noqa: E731
        seeds = opts.clock_mapseed_seeds if c["clock"] else opts.mapseed_seeds
        resolution = mapseed.resolve([key(g), key(g2)], [key(r)], seeded, orc, seeds, known,
                                     usable=lambda k: not k.startswith('["unusable"'))
        if not resolution.passed:
            kind = classify(g, r) if resolution.classification == mapseed.MISMATCH else resolution.classification
            if resolution.classification == mapseed.NO_RUST_MATCH:
                kind = f"{mapseed.NO_RUST_MATCH}:{classify(g, r)}"
    shutil.rmtree(root.parent, ignore_errors=True)
    return c, kind, g, r, resolution


def diff_detail(g, r):
    out = {"go_exit": g.get("exit"), "rust_exit": r.get("exit")}
    if "files" in g and "files" in r:
        out["files_differ"] = sorted(k for k in set(g["files"]) | set(r["files"]) if g["files"].get(k) != r["files"].get(k))[:20]
        out["go_err"], out["rust_err"] = g["stderr"][:600], r["stderr"][:600]
        out["stdout_differs"] = g["stdout"] != r["stdout"]
        out["go_stdout_head"], out["rust_stdout_head"] = g["stdout_head"][:200], r["stdout_head"][:200]
    if "responses" in g and "responses" in r:
        ids = sorted(set(g["responses"]) | set(r["responses"]), key=lambda s: int(s) if s.isdigit() else 0)
        out["responses"] = {i: {"method": g["methods"].get(i), "go": json.dumps(g["responses"].get(i))[:700],
                                "rust": json.dumps(r["responses"].get(i))[:700]}
                            for i in ids if g["responses"].get(i) != r["responses"].get(i)}
        if g["diagnostics"] != r["diagnostics"]:
            out["diagnostics"] = {"go": json.dumps(g["diagnostics"])[:800], "rust": json.dumps(r["diagnostics"])[:800]}
        out["timeouts"] = {"go": g.get("timeouts"), "rust": r.get("timeouts")}
        out["go_err"], out["rust_err"] = g.get("stderr", "")[:400], r.get("stderr", "")[:400]
    return out


def main():
    a = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    a.add_argument("rust")
    a.add_argument("--go", default=str(references.GO_ORACLE))
    a.add_argument("--go-clock", help="clock oracle (build-cli-clock-oracle.py) for PDF and PPTX cases (default: --go)")
    a.add_argument("--go-clock-mapseed", type=Path, help="clock+mapseed oracle for resampling PDF and PPTX cases")
    a.add_argument("--only", default=",".join([*REGISTRIES, *GENERATORS]))
    a.add_argument("--seed", type=int, default=20261128)
    a.add_argument("--count", type=int, default=40, help="cases per generator")
    a.add_argument("--match", help="regex: keep only cases whose group/name matches")
    a.add_argument("--out", default=str(references.REPORTS / "v010-surface-sweep"))
    a.add_argument("--scratch", help="working directory root (default: a fresh temp dir)")
    a.add_argument("--workers", type=int, default=3)
    a.add_argument("--list", action="store_true", help="print the case names and exit")
    a.add_argument("--clock-mapseed-seeds", type=mapseed.parse_seeds, default=mapseed.DEFAULT_SEEDS,
                   help="map seeds for PDF and PPTX cases (go-pdf/fpdf putimages numbers image objects in Go map order; default 1-16)")
    mapseed.add_arguments(a)
    o = a.parse_args()
    o.go_clock = o.go_clock or o.go
    o.rust, o.go, o.go_clock = (str(Path(x).resolve()) for x in (o.rust, o.go, o.go_clock))
    for attr in ("go_mapseed", "go_clock_mapseed"):
        if getattr(o, attr):
            setattr(o, attr, getattr(o, attr).resolve())
    cases = list(all_cases(o.only.split(","), o.seed, o.count))
    if o.match:
        cases = [c for c in cases if re.search(o.match, f"{c['group']}/{c['name']}")]
    names = [f"{c['group']}/{c['name']}" for c in cases]
    dup = {n for n in names if names.count(n) > 1}
    assert not dup, f"duplicate case names: {sorted(dup)[:5]}"
    if o.list:
        print("\n".join(names)); print(len(names), "cases"); return
    os.makedirs(o.out, exist_ok=True)
    o.scratch = o.scratch or tempfile.mkdtemp(prefix="v010-sweep-")

    def probe(binary):
        c = case("probe", "probe", "a -> b\n")
        return key(run_cli(binary, c, Path(o.scratch) / "probe" / "w"))
    oracle = mapseed.Oracle(o.go_mapseed or mapseed.default_oracle(Path(o.go)), o.go, probe)
    clock_oracle = mapseed.Oracle(o.go_clock_mapseed, o.go_clock, probe, mapseed.CLOCK_BUILD_COMMAND)
    registry = mapseed.Registry(o.mapseed_registry)
    jobs = [(c, o, oracle, clock_oracle, registry, i) for i, c in enumerate(cases)]
    totals, index = {}, open(os.path.join(o.out, "findings.jsonl"), "w")
    started = time.time()
    with cf.ThreadPoolExecutor(o.workers) as ex:
        for c, kind, g, r, resolution in ex.map(check, jobs):
            t = totals.setdefault(c["group"], {"cases": 0, "match": 0})
            t["cases"] += 1
            if not kind:
                t["match"] += 1
                if resolution and resolution.classification != mapseed.MATCH:
                    t[resolution.classification] = t.get(resolution.classification, 0) + 1
                continue
            short = kind.split(":")[0]
            t[short] = t.get(short, 0) + 1
            wdir = Path(o.out) / c["group"] / c["name"]
            materialize(wdir, c["files"])
            spec = {k: c[k] for k in ("group", "name", "argv", "env", "kind", "clock")}
            spec["stdin"] = c["stdin"].decode("utf-8", "replace") if c["stdin"] else None
            if c["session"]:
                spec["session"] = c["session"]
            (wdir / "case.json").write_text(json.dumps(spec, indent=1))
            rec = {"group": c["group"], "name": c["name"], "kind": kind, "argv": c["argv"], "env": c["env"],
                   **diff_detail(g, r), **(resolution.record() if resolution else {})}
            index.write(json.dumps(rec) + "\n"); index.flush()
            print(f"FAIL {kind[:80]}: {c['group']}/{c['name']}", flush=True)
    shutil.rmtree(o.scratch, ignore_errors=True)
    for alias in _ALIASES.values():
        shutil.rmtree(alias.parent, ignore_errors=True)
    print(f"DONE {json.dumps(totals)} in {time.time() - started:.0f}s", flush=True)
    if oracle.problem():
        print(f"note: {oracle.message()}", file=sys.stderr)


if __name__ == "__main__":
    main()
