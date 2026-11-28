import {test} from 'node:test';
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {mkdirSync, mkdtempSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {firstDifference, atPath, summarize, normalizeSvg, packageHashes} from './wasm-differential-scoreboard.mjs';

test('difference paths preserve dotted, empty and numeric keys', () => {
  const a = {'a.b': {'': [1, 2]}}, b = {'a.b': {'': [1, 3]}};
  const path = firstDifference(a, b);
  assert.deepEqual(path, ['a.b', '', '1']);
  assert.equal(atPath(a, path), 2);
  assert.deepEqual(firstDifference({}, {'a.b': null}), ['a.b']);
});
test('all diff values are bounded, including objects and arrays', () => {
  for (const value of ['x'.repeat(10000), {large: 'x'.repeat(10000)}, Array(10000).fill(0), undefined]) {
    assert.ok(summarize(value).length <= 600);
  }
});
test('normalization preserves XML declaration and trailing newline', () => {
  assert.equal(normalizeSvg('<?xml?><svg data-d2-version="v0.9.0"/>\n'), '<?xml?><svg data-d2-version=""/>\n');
});

test('Rust package hashes track the shared WASM used by its Node loader', t => {
  const root = mkdtempSync(join(tmpdir(), 'd2-wasm-provenance-'));
  t.after(() => rmSync(root, {recursive: true, force: true}));
  for (const dir of ['src', 'pkg/node', 'pkg/web']) mkdirSync(join(root, dir), {recursive: true});
  const entry = join(root, 'src/node.cjs');
  const loaderPath = 'pkg/node/d2_wasm_module.cjs';
  const loader = 'module.exports = require("node:fs").readFileSync(__dirname + "/../web/d2_rs_wasm_bg.wasm");';
  const legacyPath = 'pkg/node/d2_rs_wasm_bg.wasm';
  const sharedPath = 'pkg/web/d2_rs_wasm_bg.wasm';
  const hash = value => createHash('sha256').update(value).digest('hex');
  writeFileSync(entry, 'exports.D2 = class D2 {};');
  writeFileSync(join(root, legacyPath), 'legacy wasm');
  writeFileSync(join(root, sharedPath), 'shared wasm');

  const legacy = packageHashes(entry, true);
  assert.equal(legacy[legacyPath], hash('legacy wasm'));
  assert.equal(legacy[sharedPath], undefined);

  writeFileSync(join(root, loaderPath), loader);
  const first = packageHashes(entry, true);
  assert.deepEqual(first, {...legacy, [loaderPath]: hash(loader), [sharedPath]: hash('shared wasm')});

  writeFileSync(join(root, sharedPath), 'updated wasm');
  assert.deepEqual(packageHashes(entry, true), {...first, [sharedPath]: hash('updated wasm')});
  rmSync(join(root, sharedPath));
  assert.throws(() => packageHashes(entry, true), {code: 'ENOENT', path: join(root, sharedPath)});
});
