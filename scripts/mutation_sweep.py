"""Corpus mutations and byte-difference signatures for differential-scoreboard.py."""

import itertools
import json
import random
import re

import references


# Edit complete, unquoted edge statements. Leave edge maps, chains, and
# indexed edge properties alone so deleting a line cannot unbalance a map.
EDGE = re.compile(r"[ \t]*[\w.-]+[ \t]*(?:<->|->|<-|--)[ \t]*[\w.-]+[ \t]*(?::[^{};|]*)?")
SHAPE = re.compile(r"([ \t]*shape:[ \t]*)(rectangle|circle|oval|diamond)[ \t]*")
BLOCK = re.compile(r"(?:^|:\s*)(\|+)[\w-]*\s*$")
TOKEN = re.compile(rb'''<(?:(?:"[^"]*"|'[^']*')|[^<>"'])*>|[^<]+|<''')
TAG = re.compile(rb"<(/?[a-zA-Z][\w:-]*)")
ATTR = re.compile(rb'''\s+([\w:-]+)=("[^"]*"|'[^']*')''')
ENGINES = ("dagre", "elk", "tala")
THEMES = (0, 1, 3, 4, 5, 6, 7, 8, 100, 101, 102, 103, 104, 105, 200, 201, 300, 301, 302, 303)
FAMILIES = ("direction", "shape", "label", "style", "near", "grid", "edge-drop", "edge-duplicate")


def statement_lines(lines):
    block = None
    for index, line in enumerate(lines):
        stripped = line.strip()
        if block:
            if re.match(rf"{re.escape(block)}(?:\s|\{{|;|$)", stripped):
                block = None
        elif not stripped.startswith("#"):
            if match := BLOCK.search(stripped):
                block = match[1]
            else:
                yield index, line.rstrip("\r\n")


def mutations(source, rng, starting_family):
    lines = source.splitlines(keepends=True)
    statements = list(statement_lines(lines))
    # Reserve an ID absent from the input so a synthetic object cannot
    # overwrite its authored data.
    namespace = "diff_sweep"
    while namespace in source.lower():
        namespace += "_"
    additions = {
        "direction": f"direction: {rng.choice(('up', 'down', 'left', 'right'))}",
        "shape": f"{namespace}: {{shape: {rng.choice(('circle', 'oval', 'diamond', 'stored-data'))}}}",
        "label": f'{namespace}: {{label: "Snow 雪 🌿"; label.near: outside-top-left}}',
        "style": f"{namespace}: {{style: {{stroke-dash: 4; stroke-width: 3; opacity: 0.75}}}}",
        "near": f"{namespace}_anchor\n{namespace}: {{near: {namespace}_anchor}}",
        "grid": f"{namespace}: {{grid-columns: 2; grid-gap: 7; a -> b; c; d}}",
    }
    for offset in range(len(FAMILIES)):
        family = FAMILIES[(starting_family + offset) % len(FAMILIES)]
        if family in ("edge-drop", "edge-duplicate"):
            candidates = [i for i, line in statements if EDGE.fullmatch(line)]
            if not candidates:
                continue
            index = rng.choice(candidates)
            if family == "edge-drop":
                return family, "".join(lines[:index] + lines[index + 1:])
            copy = lines[index].rstrip("\r\n") + "\n"
            return family, "".join(lines[:index] + [copy] + lines[index:])
        if family == "shape":
            candidates = [(i, match) for i, line in statements if (match := SHAPE.fullmatch(line))]
            if candidates:
                index, match = rng.choice(candidates)
                pool = [shape for shape in ("rectangle", "circle", "oval", "diamond") if shape != match[2]]
                lines[index] = lines[index][:match.start(2)] + rng.choice(pool) + lines[index][match.end(2):]
                return family, "".join(lines)
        return family, source + "\n" + additions[family] + "\n"


def corpus(upstream_inputs):
    dumps = sorted(references.E2E_CASES.glob("*.json"))
    if not dumps:
        raise ValueError(f"missing upstream e2e dumps under {references.E2E_CASES}")
    for path in dumps:
        case = json.loads(path.read_text(encoding="utf-8"))
        yield f"e2e:{case['name']}", case["script"], {}
    for name, source in upstream_inputs:
        assets = {}
        if name.endswith(".d2"):
            path = references.SOURCE_CHECKOUT / name
            # Preserve sibling imports and explicitly referenced local assets
            # for on-disk examples. Test literals supply only their script.
            assets = {item.name: item for item in sorted(path.parent.iterdir())
                      if item.is_file() and item != path and item.name != "input.d2"
                      and (f"./{item.name}" in source or ("@" in source and item.suffix == ".d2"))}
        yield name, source, assets


def jobs(sources, seed, cap):
    rng = random.Random(seed)
    rng.shuffle(sources)
    for index, (name, source, assets) in enumerate(sources):
        family, variant = mutations(source, rng, index % len(FAMILIES))
        for engine in ENGINES:
            options = [f"--layout={engine}", f"--theme={rng.choice(THEMES)}", "--pad=0"]
            if rng.getrandbits(1):
                options.append("--sketch")
            for kind, text in (("original", source), (family, variant)):
                if cap == 0:
                    return
                yield name, text, kind, options, {}, assets
                cap -= 1


def svg_difference(left, right):
    """Locate the first changed SVG token and attribute in exact bytes."""
    for go, rust in itertools.zip_longest(TOKEN.finditer(left), TOKEN.finditer(right)):
        a, b = (match[0] if match else b"" for match in (go, rust))
        if a == b:
            continue
        go_tag, rust_tag = TAG.match(a), TAG.match(b)
        if go_tag and rust_tag and go_tag[1] == rust_tag[1]:
            name = go_tag[1]
            for x, y in itertools.zip_longest(ATTR.findall(a), ATTR.findall(b)):
                if x != y:
                    keys = b" vs ".join(dict.fromkeys(attr[0] for attr in (x, y) if attr))
                    name += b" @" + keys
                    break
        else:
            a_tag = go_tag[1] if go_tag else b"text" if go else b"end"
            b_tag = rust_tag[1] if rust_tag else b"text" if rust else b"end"
            name = a_tag if a_tag == b_tag else a_tag + b" vs " + b_tag
        return name.decode(), {"go_offset": go.start() if go else len(left),
                               "rust_offset": rust.start() if rust else len(right),
                               "go": a[:500].decode(errors="replace"),
                               "rust": b[:500].decode(errors="replace")}
    raise ValueError("cannot locate a difference in identical SVG bytes")
