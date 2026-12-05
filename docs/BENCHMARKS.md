# d2-rs vs Go D2: benchmarks

This doc gives the speed and memory of d2-rs against Go D2, how they were
measured, and the caveats. Every timed row also compares the outputs.

Go D2 here is the published v0.10.1 release binary for Linux arm64
(checksum-verified), including its bundled TALA engine, and `d2js` built
from the v0.10.1 source with the pinned toolchain. A row only counts if both
produced the same output. d2-rs is 0.1.12 (public `main` 172a7873).

**Host:** one GCP c4a-standard-16 spot VM (arm64, 16 vCPUs), created for the
run, idle apart from the benchmark, and deleted afterwards (2026-12-05).

## Correctness first

All speed and memory numbers below are for identical output. The parity
gates come first:

- **e2e golden suite:** all 957 applicable rows match: 946 SVGs plus 11
  expected errors, across Dagre, ELK and TALA.
  - `scripts/e2e-scoreboard.py` compares the SVG bytes.
  - It normalizes only three things: the XML declaration, the
    `d2-version` stamp and the trailing newline.
- **Perf-bench:** compares raw bytes against the Go binary's own output. All
  56 rows are identical, at every repeat.
- **WASM:** compares d2-rs's WASM SVG with Go `d2js`'s. 36 of 36 are identical.

## Native CLI

**Harness:** `scripts/perf-bench.py`.
- It takes 12 upstream e2e cases: the six largest plus six spread across the
  smaller ones, with each engine and several output formats, giving 56 rows
  (24 Dagre, 18 ELK, 14 TALA).
- Each row runs `--repeat 5`, and the report gives medians.
- Peak RSS is the child process's `ru_maxrss`, measured one invocation at a
  time.

Rust/Go ratios (below 1.0 means d2-rs is faster or smaller):

| Engine | median wall | total wall | worst wall | median peak RSS | worst peak RSS |
|---|---:|---:|---:|---:|---:|
| Dagre | 0.37x | 0.43x | 0.79x | 0.67x | 0.81x |
| ELK | 0.40x | 0.46x | 0.80x | 0.69x | 0.86x |
| TALA | 0.72x | 0.95x | 1.07x | 0.74x | 0.92x |

Go D2 v0.10.1 made TALA much faster than the master commit this table was
first measured against (TALA then: 0.71x median, 0.88x total, 0.92x worst).
One TALA row is over Go: `stable/dense` SVG at 1.07x. The largest TALA
board, `real_world/tpmjs_architecture`, takes 1.11 s against Go's 1.09 s,
with 145 MB peak RSS against 158 MB.

The cases are:
- `measured/empty-shape`, `regression/empty_nested_grid`, `stable/li2`;
- `stable/grid_edge_across_cell`, `stable/classes`, `patterns/real`;
- `stable/giant_markdown_test`, `stable/arrowhead_scaling`, `stable/grid_large_checkered`;
- `real_world/tpmjs_architecture`, `regression/grid_oom`, `real_world/spyre_encoder`.

Reproduce (needs the Go oracle and the e2e case dump from
[REFERENCES.md](REFERENCES.md)):

```sh
cargo build --release --locked -p d2-rs
uv run python scripts/perf-bench.py --rust target/release/d2-rs \
  --output perf.json --repeat 5
```

## WebAssembly in Node

**Harness:** `scripts/wasm-vs-go/` (see its [README](../scripts/wasm-vs-go/README.md)).
- **Go side:** `d2js`, built from v0.10.1 with `GOOS=js GOARCH=wasm` and the
  same version stamp, driven through `d2.compile` / `d2.render`.
- **d2-rs side:** its `D2` facade.
- Both run in-process with no workers, in Node 22, and each measurement runs
  in a fresh process.
- It uses 12 cases × 3 engines, and reports the median of 3 runs after one
  warm-up.

| Engine | median wall | total wall | worst wall | median peak RSS |
|---|---:|---:|---:|---:|
| Dagre | 0.42x | 0.38x | 0.52x | 0.52x |
| ELK | 0.41x | 0.38x | 0.49x | 0.55x |
| TALA | 0.41x | 0.36x | 0.48x | 0.80x |

| | Go `d2js` | d2-rs |
|---|---:|---:|
| Module size, raw / gzip -9 / Brotli 11 | 48.0 / 12.3 / 8.9 MB | 28.9 / 9.5 / 6.3 MB |
| Startup (instantiate + init) | ~283 ms | ~48 ms |
| TALA `tpmjs_architecture` | 19.8 s | 6.9 s |
| TALA `arrowhead_scaling` | 7.6 s | 2.8 s |

TALA's lead is larger in WASM than natively. In WASM, Go runs its goroutines on
one thread, so the concurrent TALA seeds lose their parallelism; d2-rs also
runs them one after another there, but its single-thread speed carries over.

Upstream `master` (after v0.10.1) is moving `d2js` to TinyGo with a 12 MB
raw, 4.1 MB Brotli size budget. That would be smaller than d2-rs's module,
which is not yet size-optimized (no `wasm-opt`, no size profile).

## Whole corpus, every format

`scripts/corpus-perf-sweep.py` covers every e2e case: SVG, TXT, PNG, PDF,
PPTX and GIF (125 ms frames), each with all three engines, 5,382 jobs. Pass 1
times each job once per implementation; every row over Go is then re-timed
with 5 interleaved runs (medians). Remote-icon cases are skipped, as in
perf-bench. Both CLIs write the same output file name, and PNG, PPTX and GIF
bytes equal Go's on every case where Go writes output (PDF embeds Go's
wall-clock date).

Rust/Go ratios on Linux arm64:

| Output | median wall | median peak RSS | rows slower than Go | rows larger than Go |
|---|---:|---:|---:|---:|
| SVG, Dagre / ELK | 0.28x / 0.28x | 0.66x / 0.66x | 0 | 0 |
| SVG, TALA | 0.42x | 0.74x | 12 of 297 | 0 |
| TXT, Dagre / ELK | 0.25x / 0.25x | 0.66x / 0.66x | 0 | 0 |
| TXT, TALA | 0.40x | 0.73x | 13 of 296 | 0 |
| PNG, Dagre / ELK / TALA | 0.36x / 0.36x / 0.44x | 0.78x / 0.77x / 0.83x | 0 | 46 of 886 |
| PDF, Dagre / ELK / TALA | 0.40x / 0.40x / 0.44x | 0.70x / 0.71x / 0.75x | 0 | 0 |
| PPTX, Dagre / ELK / TALA | 0.35x / 0.35x / 0.41x | 0.72x / 0.72x / 0.78x | 0 | 0 |
| GIF, Dagre / ELK / TALA | 0.42x / 0.42x / 0.48x | 0.69x / 0.70x / 0.76x | 2 of 261 (TALA) | 0 |

73 rows of 5,382 are over Go on one measure, against none at the previous
pin:

- **TALA, wall time (25 SVG/TXT rows):** mid-size boards where Go v0.10.1's
  faster TALA now edges ahead, at most 1.19x (`stable/nesting_power`, 0.42 s
  against 0.35 s), then `stable/us_map` and `real_world/mocha_soc` at 1.13x;
  `real_world/tpmjs_architecture` is level at 1.02x.
- **PNG, peak RSS (46 rows):** grid-heavy boards reach up to 1.51x Go's peak
  RSS (`regression/slow_grid`, `regression/grid_oom`), while still taking
  0.24-0.6x Go's wall time.
- **GIF, wall time (2 TALA rows):** boards under 50 ms, at most 1.29x
  (`txtar/bidirectional-connection-animation`, 58 ms against 45 ms).

The binaries: d2-rs is 42.7 MB on Linux arm64 against Go v0.10.1's 39.9 MB
(1.07x).

Reproduce (Go oracle and e2e case dump as for perf-bench; about 30 minutes):

```sh
cargo build --release --locked -p d2-rs
uv run python scripts/corpus-perf-sweep.py --rust target/release/d2-rs \
  --output corpus.json --repeat 5
```

## Generated scale sweep

`scripts/scale-sweep.py` measures deterministic chains, fan-out trees, grids,
sparse and dense graphs, nested containers, sequence diagrams, SQL tables
and long-label boards at 25, 50, 100, 200, 400 and 800 nodes. It runs SVG
with Dagre, ELK and TALA, plus Dagre PNG/PDF. Each row records median wall,
CPU and peak RSS from three interleaved runs per binary. SVG and PNG must
match Go in every sample; PDF bytes are not comparable. Reports include
per-family tables and flag ratios that grow with size, including ratios
still below Go. On a shared host, use CPU and peak RSS to decide which
costs to investigate; confirm wall time on a quiet host.

```sh
uv run --no-project python scripts/scale-sweep.py \
  --output oracle-cache/reports/scale-sweep/scale.json
```

The sweep enforces a 300 s timeout per invocation, a 128 MiB per-file limit
and a 1 GiB cumulative capture budget. A Go timeout is a recorded skip; a
Rust timeout when Go finishes fails. Budget exhaustion stops the capture.
Matching Go budget rejections are recorded as skips; Rust must reject the
same input with the same error before the row can be skipped.
Measurement-worker failures retain their exit status and diagnostics in a
failed row; the remaining queue still runs. Unavailable measurements stay null.
Use `--families`, `--sizes`, `--engines` and `--formats` to narrow subsequent
runs. Generated inputs and output samples stay beside the report in the
ignored cache. The scoreboard exits nonzero for output differences, failed
runs, exceeded budgets, or performance boards above Go or rising with size.

Raster stress families are opt-in: `markdown`, `emoji`, `opacity`, `gradient`,
`code-block`, `shadow` and `labeled-edges`. For example, use
`--families markdown,emoji,opacity,gradient --sizes 10,40,160,480 --engines dagre --formats png`.
Here size counts list items, code lines, painted nodes or labeled edges.

### Results

Measured at the previous pin (Go D2 `master` 6a7b48378, before v0.10.1), not
yet rerun against v0.10.1. Ratios are wall / CPU / peak RSS against Go, quiet
arm64. Every Dagre and
ELK family is under Go at every size where Go produces output: the worst are
ELK sparse at 400 nodes (1.23 wall, 0.99 CPU) and Dagre SQL at 800 (1.08
RSS). Sequence diagrams reach 0.93-0.94 wall and about 1.0 RSS at 800 actors.
TALA is the open engine at scale: fan-out at 200-400 nodes is 1.5-1.75x wall
with CPU near or under Go (TALA's parallel seeds overlap less), long labels
at 100 nodes reach 1.15x RSS, and nested at 100 nodes uses 2.24x Go's peak
RSS. Larger TALA boards hit TALA's work limits in both implementations.

Other generated sweeps (`raster-stress.py`, `feature-stress.py`,
`registry-sweep.py`, `fuzz-differential.py`) and their open findings are
listed in [STATUS.md](STATUS.md).

## Where the speed comes from

The algorithms are not new. Every change is an exact refactor of a profile
hotspot, checked against the Go source and the scoreboards. The main sources:

- **Front end:** the CLI compiles and validates once instead of repeatedly.
  Font tables are sorted and served from static bytes. Markdown regexes are
  built lazily.
- **TALA placement and packing:** dense bitsets and hash sets replace general
  maps, and ancestry chains are cached while the topology is stable. The
  arena nodes have cache-line layouts.
- **TALA routing:** heap sifts move a hole instead of swapping. The search
  graph is a flat CSR adjacency table, with 8-byte queue entries and u32 slots.
  Search state is pooled per thread.
- **Memory:**
  - Each routing pass's freed memory goes back to the OS right away.
  - At most two TALA seeds route at once. This doesn't change the output:
    every seed still runs, and the winner is still chosen by score and then
    index.
  - On Linux the CLI turns off transparent huge pages for its own process.

## Caveats

- **Hosts:** native timing is Linux arm64 only for v0.10.1. TALA's three
  benchmark boards were also timed on a clean x86-64 VM (about level with
  Go). macOS was not benchmarked.
- **Architecture:** Go fuses multiply-add on arm64 but not on x86-64, so
  last-bit float output differs between them. d2-rs mirrors that per
  architecture; each architecture's output is compared with Go built for it
  ([FIXTURES.md](FIXTURES.md#host-architecture)).
- **WASM:** measured in Node only, not in browsers.
- **Go settings:** Go runs with default settings (no `GOGC` or `GOMAXPROCS`
  tuning).
- **Allocator:** d2-rs's native CLI uses mimalloc with a 2 ms purge delay.
  The WASM build uses the default dlmalloc.
- **Representativeness:** both harnesses use upstream's own e2e corpus, not
  real-world diagrams; perf-bench is a fixed 12-case sample of it.
