#!/usr/bin/env python3
"""Replay the pinned Go bounded and repeated-pass grid search reference cases."""
import argparse
import importlib.util
import json
from pathlib import Path

import references
from references import digest
from layout_oracle_fixtures import (
    GRID, GRID_SEARCH_CAPTURE_ENV, GRID_SEARCH_HOOK, GRID_SEARCH_REPLACEMENTS,
    GRID_SEARCH_TEST_FILE, GRID_SEARCH_TESTS, grid_test_command, read_grid_search_calls,
    validate_grid_search_calls,
)

ROOT = references.ROOT


def compare(calls, results):
    validate_grid_search_calls(calls)
    rows = []
    complete = len(results) == len(calls)
    for test in GRID_SEARCH_TESTS:
        indexes = [i for i, call in enumerate(calls) if call['test'].split('/')[0] == test]
        matched = sum(calls[i]['result'] == results[i] for i in indexes) if complete else 0
        rows.append(dict(test=test, calls=len(indexes), matched_calls=matched,
            outcome='match' if matched == len(indexes) else 'mismatch'))
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--native-test', required=True, type=Path)
    parser.add_argument('--capture', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--reuse', action='store_true')
    args = parser.parse_args()
    source = references.verify_source()
    spec = importlib.util.spec_from_file_location('cli', ROOT/'scripts/cli-scoreboard.py')
    cli = importlib.util.module_from_spec(spec); spec.loader.exec_module(cli)
    capture = args.capture.resolve()
    runner = args.native_test.resolve(); runner_hash = digest(runner)
    originals = [GRID_SEARCH_TEST_FILE, 'performance_test.go', 'search_reference_test.go',
                 'layout.go', 'grid_search.go', 'grid_partition.go']
    bindings = dict(source_commit=references.SOURCE_COMMIT, package=GRID,
        hook_sha256=digest(ROOT / GRID_SEARCH_HOOK),
        sources={str(Path(GRID) / name): digest(source / GRID / name) for name in originals})
    env = references.release_go_env()
    env.update(TMPDIR=str(capture/'tmp'))
    env[GRID_SEARCH_CAPTURE_ENV] = str(capture/'calls')
    if not args.reuse:
        capture.mkdir(exist_ok=False); (capture/'tmp').mkdir()
        command = grid_test_command(source, capture, GRID_SEARCH_TEST_FILE, GRID_SEARCH_REPLACEMENTS,
                                    GRID_SEARCH_HOOK, GRID_SEARCH_TESTS)
        result = cli.bounded_run(command, env, capture, capture/'go.jsonl', 600, cwd=source)
        assert result == {'exit':0,'failure':None}, result
        events = cli.events(capture/'go.jsonl')
        paths = sorted((capture/'calls').glob('*.json')) + [capture/'go.jsonl']
        read_grid_search_calls(paths[:-1], events)
        manifest = dict(bindings,go=result,original_assertions=events,
            captured_sha256={str(p.relative_to(capture)):digest(p) for p in paths})
        (capture/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
    manifest = json.loads((capture/'manifest.json').read_text())
    assert all(manifest.get(k) == v for k,v in bindings.items()), 'changed source/hook'
    assert manifest['go'] == {'exit':0,'failure':None}
    paths = sorted((capture/'calls').glob('*.json')) + [capture/'go.jsonl']
    assert {str(p.relative_to(capture)):digest(p) for p in paths} == manifest['captured_sha256'], 'changed capture inventory/bytes'
    events = cli.events(capture/'go.jsonl')
    assert manifest['original_assertions'] == events, 'original assertion log differs from the manifest'
    calls = read_grid_search_calls(paths[:-1], events)
    replay = capture/('replay-'+args.output.stem); replay.mkdir(exist_ok=False)
    request, response = replay/'input.json', replay/'output.json'
    request.write_text(json.dumps([c['input'] for c in calls])+'\n')
    env.update(D2RS_GRID_SEARCH_REQUEST=str(request), D2RS_GRID_SEARCH_RESPONSE=str(response))
    native = cli.bounded_run([str(runner),'--exact','grid::search_api_tests::replay','--ignored','--nocapture'],
        env,replay,replay/'native.log',600,cwd=ROOT)
    results = json.loads(response.read_text()) if native == {'exit':0,'failure':None} and response.exists() else []
    assert digest(runner) == runner_hash, 'native executable changed'
    rows = compare(calls, results)
    report = dict(bindings,capture=str(capture),replay=str(replay),runner=str(runner),runner_sha256=runner_hash,
        rows=rows,calls=calls,results=results,native=native,original_assertions=manifest['original_assertions'],
        controls=dict(total_bytes=1<<30,file_bytes=128<<20,minimum_free_bytes=20<<30,deadline_seconds=600),
        projection='Complete ordered object-ID partitions from the original getBestLayout calls. Inputs only in native requests; original Go reference assertions unchanged. No allocation/cache or full-layout parity inferred.')
    args.output.write_text(json.dumps(report,indent=2)+'\n')
    print(json.dumps(rows,indent=2))
    return int(any(row['outcome'] != 'match' for row in rows))


if __name__ == '__main__':
    raise SystemExit(main())
