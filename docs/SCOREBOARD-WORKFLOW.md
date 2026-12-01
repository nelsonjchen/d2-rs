# Scoreboard workflow

This doc lists the scoreboards that measure d2-rs against upstream Go D2,
how to run each one, and what counts as passing. Work is chosen by these
scoreboards: fix whatever breaks the most of them, and never regress one.

All of them compare against the Go D2 pinned in `reference-manifest.json`.
Set up the references first (`docs/REFERENCES.md`). Python scripts run with
uv; reports default to the gitignored `oracle-cache/reports/` or
`.reference/` and are never committed.

Build the CLI once for the scoreboards that run it:

```sh
cargo build --release --locked -p d2-rs
```

If other builds may run while a scoreboard is scoring, score a copy of the
binary so it cannot change mid-run.

## The scoreboards

### e2e goldens

```sh
uv run --no-project python scripts/e2e-scoreboard.py --rust target/release/d2-rs --output e2e.json
```

The v0.10.1 release removes the upstream `e2etests` suite. The scoreboard
keeps all 963 case/engine pairs from the v0.10.0 suite and compares every
output file against the pinned v0.10.1 Go CLI byte for byte. It records the
target hash from the primary SVG and the full output inventory. The
`--engines`, `--filter`, and `--jobs` flags control the run.

`svg-match` requires equal inventories and bytes. `error-match` requires
the expected error from both CLIs, equal exit codes and empty output
inventories. `target-match` records equal target hashes when output differs.
Crashes, timeouts and missing output fail. `inapplicable-*` and
`no-golden` rows never pass. `--go <oracle>` selects an explicit Go binary.

`--historical-goldens` reproduces the old comparison, including its XML
declaration, version stamp and trailing newline treatment. The v0.10.0
release CLI and checked-in golden differ on `stable/complex-layers/tala`.

On Linux, `scripts/windows-e2e-scoreboard.py --go <pinned-Windows-Go.exe>`
compares the complete output file inventory from Windows Go and Rust under
Wine. Build Rust with `cargo build --locked --profile diagnostic -p d2-rs
--target x86_64-pc-windows-gnu`; cross-build Go from the manifest's checkout
with `GOOS=windows GOARCH=amd64` and the manifest's version stamp. The script
checks the Go commit, toolchain, architecture and version, and reports errors,
timeouts and missing child outputs as failures. `--wine` selects a Wine loader;
`WINEPREFIX` selects its configuration. Reports and failing witnesses stay in
`oracle-cache/reports/`. The Windows comparison normalizes only version stamps.

### Oracle test tier

```sh
scripts/test-oracle.sh
```

Regenerates the Go-oracle fixtures, then runs `cargo test` with every
crate's `oracle-fixtures` feature. These tests compare internal results
(parser and IR output, layout geometry, Markdown, math, rasters, exporters)
with Go's at each stage. Passing means every test passes; a missing fixture
fails. See `docs/FIXTURES.md`, including how to run it per architecture.

### Differential CLI

```sh
uv run --no-project python scripts/differential-scoreboard.py --rust target/release/d2-rs
```

Runs Go and Rust on upstream `.d2` files and test scripts, each with one
seeded mutation (`--seed`, `--cap` cases), and compares exit code, stdout,
stderr and output bytes. A case passes as `match`, or as `mapseed-match` or
`known-mapseed` (see "Map order" below). Mismatches are printed
grouped by cluster; Go crashes or timeouts, unscored outputs and budget
exhaustion are counted apart, never as matches. A few mismatch clusters
remain open.

For a fresh search, add `--expanded-matrix --seed 20261103` and use a
clock oracle (`scripts/build-cli-clock-oracle.py`, `--go <clock-oracle>
--epoch 946782245`, plus `--go-mapseed <clock+mapseed oracle>`). This mode preserves the older queues and adds all
bundled themes, both dark themes, pad/center/scale/sketch sweeps, deeper
containers, relative near, grids, table/class shapes, Markdown, LaTeX and
icons. Each original and mutated source runs on Dagre, ELK and TALA;
`--cap` truncates this queue, so use at least six times the corpus size to
cover every input. Exports and layer targets/animation are sampled. Reports
include outcome counts per mutation family and command. The capture limit
remains 1 GiB total and 128 MiB per file.

### Differential WASM

```sh
pnpm --dir crates/d2-rs-wasm exec node ../../scripts/wasm-differential-scoreboard.mjs \
  --seed 20261102 --cap 2000 --timeout 30000
```

Compares the d2-rs WASM package with Go's `d2js` through their public Node
APIs: the complete compile response and render result, including errors,
each case in a fresh process. Build both packages and the pinned Go CLI
as described in `scripts/wasm-vs-go/README.md`. The harness checks the Go
CLI against the published checksum for the host. A case passes only if
both results are deeply equal. Timeouts and crashes are recorded and
never match. Results go to `oracle-cache/reports/wasm-differential/`.

### CLI suite

The `cli-scoreboard.py` replay applies to the historical v0.10.0
`e2etests-cli` suite. Use the CLI mode runner for the v0.10.1 package tests.

```sh
uv run --no-project --with pillow python scripts/cli-scoreboard.py \
  --rust target/release/d2-rs --capture <fresh-dir> --output cli.json
```

Runs upstream's `e2etests-cli` test bodies against the pinned Go CLI, then
the same bodies against d2-rs, using a hook installed in `../d2-trace`. Two
tiers: the test assertions, and the retained goldens. A golden counts only
if the pinned Go reproduces it too. SVG uses the e2e normalizations; PNG and
GIF compare decoded pixels and frames; PDF and PPTX compare exact bytes.
Skipped, unsupported, timed-out and missing results never pass. The v0.10.0
inventory includes the LaTeX gradient font-color assertions for SVG and PNG.
`--capture` requires a fresh directory. `--reuse` rescores a completed capture.

The CLI mode runner exercises the export-selection and private-network
environment assertions from `d2cli/export_test.go` and `d2cli/help_test.go`.
Select `--suite export` or `--suite network` with the same `--rust`,
`--capture`, `--output`, and `--reuse` options.

```sh
uv run --no-project python scripts/cli-mode-scoreboard.py --suite export \
  --rust target/release/d2-rs --capture <fresh-dir> --output cli-mode.json
```

### Grid search

Pass the d2-rs-layout unit-test executable from
`cargo test -p d2-rs-layout --lib --no-run` to
`scripts/grid-search-scoreboard.py --native-test <executable> --capture <fresh-dir> --output <report>`.
The Go overlay captures the 643 calls from v0.10.0's bounded and repeated-pass
reference tests and requires each original assertion to pass. The native
runner receives the captured inputs and must reproduce every ordered
partition. Use `--reuse` to replay the same verified Go capture with a
different native runner.

### Performance

```sh
uv run python scripts/perf-bench.py --rust target/release/d2-rs --output perf.json --repeat 5
```

Times 12 fixed upstream e2e cases with each engine against the pinned Go CLI
and compares the outputs byte for byte. A row passes when the outputs are
identical and d2-rs's wall time and peak RSS are below Go's (ratio < 1.0).

```sh
uv run python scripts/corpus-perf-sweep.py --rust target/release/d2-rs --output corpus.json
```

The release gate for speed: every e2e case with every engine as SVG, plus
PNG, PDF, PPTX and GIF, about 2,000 jobs. perf-bench alone once hid export
formats running at twice Go's time. Every row it prints as slower or larger
than Go is a failing board. Method and current results: `docs/BENCHMARKS.md`.

### Beyond the corpus

Upstream's corpus is small, well-formed and uses few code languages, so
passing it hid real gaps. These sweeps generate inputs instead and compare
the outputs, and for some the time and memory, with the pinned Go CLI:

- `scripts/scale-sweep.py`: layout families from 25 to 800 nodes on every
  engine. A row fails when it is over Go or its ratio grows with size.
- `scripts/raster-stress.py` and `scripts/feature-stress.py`: one raster or
  language feature at a time, at growing size.
- `scripts/registry-sweep.py`: every shape, label position, style keyword,
  arrowhead and CLI flag as small boards.
- `scripts/chroma-differential.py`: one snippet per Chroma lexer.
- `scripts/fuzz-differential.py`, then `scripts/fuzz-minimize.py` on each
  witness: random structural mutations of corpus inputs.

Each distinct mismatch cluster is a failing board. Open findings are in
`docs/STATUS.md`, "Beyond the upstream corpus".

### Map order

Go randomizes map iteration, so a few inputs (mostly Dagre's
`shiftReachableDown`) have more than one Go output. Every harness above that
compares Go with d2-rs (`differential-scoreboard.py` and
`language-combination-sweep.py`, `graph-differential.py`, `layout-hunt.py`,
`fuzz-differential.py`, `shape-trace-differential.py`, `registry-sweep.py`,
`embedded-images-sweep.py`, `cli-diff-scoreboard.py`, the stress and scale
sweeps, `perf-bench.py` and `corpus-perf-sweep.py`) resamples a differing
case with the seedable-map oracle (`scripts/build-mapseed-oracle.py`) through
`scripts/mapseed.py` and reports one classification per case:

| classification | meaning | passes |
| --- | --- | --- |
| `match` | stock Go and d2-rs agree | yes |
| `mapseed-match` | d2-rs equals Go's output under at least one map seed; the record lists the seeds and the number of Go variants seen | yes |
| `known-mapseed` | a `mapseed-match` on an input listed in `tools/fixtures/inputs/mapseed-cases.json` | yes |
| `go-nondeterministic-no-rust-match` | Go's output varies with the map seed, and d2-rs equals none of its outputs: a d2-rs bug | no |
| `mismatch` | Go gives one output under every seed and d2-rs differs | no |
| `mapseed-oracle-missing` | the case needed the seeded oracle, which is absent or not paired with `--go` (the message names the build command) | no |

Each harness keeps its own error-match rules. Seeds default to 1-16
(`--mapseed-seeds`) and the record lists every matching seed. A seeded
comparison passes when Rust matches a seeded output. `perf-bench.py` and
`corpus-perf-sweep.py` resample non-PDF Go-vs-Go disagreements and PDFs
where a Rust sample misses the captured Go variants. Seeded runs are untimed.
A PDF comparison masks the CreationDate and ModDate digits and compares all
remaining bytes against captured Go variants. Harnesses that run a clock
oracle need a clock+mapseed build as `--go-mapseed`
(`build-cli-clock-oracle.py --mapseed`). Summaries
print per-classification counts, for example `dagre: 299/300 match, 1
mapseed-match (seeds 3,9)`, and list every failing input. `--record-mapseed`
adds inputs whose Go output varied to the registry; nothing else writes it,
and it holds no oracle output. `scripts/fuzz-minimize.py` reduces a
`go-nondeterministic-no-rust-match` finding while Go still varies across the
seeds and d2-rs equals none of its outputs, and skips
`mapseed-oracle-missing` findings with the build command.

## Checking a change

Score before and after the change, then diff the two reports. The delta
must show zero regressions:

```sh
uv run --no-project python scripts/e2e-scoreboard-delta.py before.json after.json
uv run --no-project python scripts/cli-scoreboard-delta.py before.json after.json
```

## Finding the next fix

1. Group the remaining failures by the field or cluster that differs. A
   field that fails the same way on Dagre, ELK and TALA is a renderer or
   exporter bug, and fixing it pays three times.
2. Diff one board in detail. This needs a CLI built with
   `--features diagnostic-traces`:

   ```sh
   cargo build --profile diagnostic -p d2-rs --features diagnostic-traces
   cp target/diagnostic/d2-rs target/diagnostic/d2-rs-traces
   uv run --no-project python scripts/e2e-target-diff.py stable/direction --engine dagre
   ```
3. Reduce a failing input to a minimal witness while the symptom holds:

   ```sh
   uv run --no-project python scripts/reduce-d2-witness.py in.d2 -- \
     sh -c 'target/release/d2-rs --layout=tala "$0" out.svg 2>&1 | grep -q "<symptom>"'
   ```
4. Check that the pinned Go CLI behaves correctly on the witness. Then
   compare the Rust code with the Go source and fix the earliest divergence.
   Never special-case a fixture's output.

## D2 v0.10.1 release oracle

Use the manifest's v0.10.1 oracle built with the upstream release flags.
The Linux arm64 source build matches the published binary byte for byte.
The architecture rules in [FIXTURES.md](FIXTURES.md) apply to both native
and seeded captures. Isometric rendering scoreboards were retired with
upstream #3048. The ordinary export performance and differential boards
continue to cover the supported formats.
