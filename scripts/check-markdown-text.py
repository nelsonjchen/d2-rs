#!/usr/bin/env python3
"""Capture the pinned Goldmark parser's inline text append and coalescing.

Regenerate with `uv run --no-project python scripts/regen-fixtures.py
--only goldmark-text-merge`. The Rust comparison is gated by oracle-fixtures.
"""
from itertools import product
from references import ROOT
from fixture_recipe import write_request_fixture
from goldmark_oracle import build, prepare_module, run_json


def segment(start, stop, padding=0, force=True):
    return {'Start': start, 'Stop': stop, 'Padding': padding, 'ForceNewline': force}


def text(seg, *, owned=False, soft=False, hard=False):
    return {'Kind': 'Text', 'Segment': seg, 'Owned': owned, 'Soft': soft, 'Hard': hard}


harness = ROOT / 'tools/markdown-text-oracle/main.go'
module, dep = prepare_module('markdown-text-oracle', harness, copy_goldmark=True)
assert dep is not None
binary = build(module, overlay={
    str(dep / 'parser/oracle_append.go'): str(harness.with_name('oracle_append.go.txt')),
})
requests = []
# V2 coalesces via the parser's append helper for source-backed text and
# preserves the left node's line-break state. Owned text exercises the
# allocation path. Label-to-text replacement is captured by
# goldmark-link and delimiter-to-text replacement by goldmark-context.
for source, owned, soft, hard, padding, start in product(
    [b'abc', b'a\nc'], [False, True], [False, True], [False, True], [0, 1], [1, 2, 3]
):
    left = text(segment(0, 2, 2), owned=owned, soft=soft, hard=hard)
    requests.append({
        'Source': source.hex(), 'Children': [left], 'Segment': segment(start, 3, padding),
    })
# An owned value has a zero index, which must not coalesce with this segment.
requests.append({
    'Source': b'abc'.hex(), 'Children': [text(segment(0, 2), owned=True)],
    'Segment': segment(0, 1),
})
code = {'Kind': 'CodeSpan'}
for source, start in [(b'abc', 0), (b'', 0), (b'  abc', 2)]:
    for children in [[], [code], [text(segment(0, 2)), code] if len(source) >= 2 else [code, code]]:
        requests.append({
            'Source': source.hex(), 'Children': children, 'Segment': segment(start, len(source)),
        })
for source in [b'\\*tail', b'&amp;tail', b'&#42;tail', b'\0tail', b'\xfftail']:
    for force in [False, True]:
        end = len(source) - 4
        requests.append({
            'Source': source.hex(), 'Children': [text(segment(0, end))],
            'Segment': segment(end, len(source), force=force),
        })
results = run_json(binary, requests)
write_request_fixture('crates/d2-rs-text/tests/fixtures/text-merge.json', requests, results)
print(f'{len(requests)} Goldmark inline text append requests captured')
