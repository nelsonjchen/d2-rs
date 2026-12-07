# Changelog

All notable changes to d2-rs are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). Before 1.0, a minor version may
change public Rust APIs.

Each release names the upstream Go D2 commit it matches, from
[`reference-manifest.json`](reference-manifest.json).

## [Unreleased]

## [0.1.14] - 2026-12-07

Matches Go D2 v0.10.1. Crates, the npm package, prebuilt binaries and Windows
installers.

### Fixed

- A root-level `class:` now applies its direction and grid settings to the
  diagram, and grids whose cells repeat the grid's own name (`x: {x: {x}}`)
  lay out instead of failing with a repeated-ID error.
- A later class or the object itself changing an object's shape now drops
  earlier sql-table shape options as in Go, and dotted `shape.<x>` keys on
  connections and arrowheads report Go's `"shape" must be the last part of
  the key`.
- TALA orders edges for routing by Go's node distance (fused on arm64, with
  Go's center term), so near-tied edges route in Go's order and grid boards
  pick Go's lanes.
- `d2 lint --motion` and the MCP `lint_motion` tool now report Go's motion
  findings (crowded starts, label reading time, replacements) with Go's error
  order. MCP replies escape and order JSON like Go, and `tools/list` lists
  Go's five tools; the `storyboard` tool still errors on valid documents
  until its renderer is ported.
- Compiler diagnostics follow Go more closely: no warnings alongside IR
  errors, no deprecation warnings for maps Go never compiles (vars, unused
  classes, nulled objects), shape-option errors in Go's order, keyword error
  columns in dotted keys, and `&shape`/`&constraint` glob filters match
  canonical names (`SQL_TABLE` matches `sql-table`).
- Markdown labels follow goldmark on nested lists, quotes, setext headings,
  ordered-list starts, image alt text and raw HTML sizing; head-only HTML
  elements error as in Go; a quoted list no longer hangs. Code blocks lex
  raw strings and docstrings like Go's regexp2. Text shapes with a link and
  tooltip keep Go's width, arrowhead labels beside block-string edge labels
  measure in the edge's language, and CapsLock themes uppercase edge labels.
- `d2 validate --warn` and MCP `check` now report Go's opt-in warnings
  (`unmatched-glob`, `overwritten-style`) and the default
  `contradictory-glob-filters` rule. Deprecated names in glob filter values
  (`&shape: sql_table`) now warn as in Go.
- Grid diagrams place cells from a zero cursor and apply Go's shifts in Go's
  order, so cell and route coordinates match Go exactly on dagre and ELK.
- Raster exports draw legend image icons instead of the unavailable-image
  placeholder: legend shapes are preloaded as Go does.
- Image probe errors name the declared or sniffed MIME type, and empty or
  malformed files report Go's messages.
- @d2-rs/wasm matches d2js on more of its API: `validate()` returns compiler
  source warnings, `renderSVG` honors `animateDuration` for linked-layer zoom,
  `compile()` groups class lassos and marks caption cues as Go's exporter does
  and omits `layoutContinuity` after an intervening layer, `getELKGraph` uses
  absolute edge ids, and `animateInterval` accepts values above 2^31-1.
- PNG, GIF and PDF exports of v2 sequence diagrams (`shape: sequence-diagram`)
  now draw frames, frame titles, message numbering, lifeline label gaps and
  code notes as Go does; only SVG matched before.
- Sequence diagrams with a root-level `near` object order its edges and shapes
  as Go does: Go extracts constant-near objects before the sequence layout, so
  they never take sequence roles or z-indexes.
- More LaTeX script arguments match mathjax-go: `x^\sin(x)` keeps the
  function name alone in the script, and unbraced matrix commands, `\hline`
  and font declarations give Go's error boxes instead of failing the render.
- TALA routes edges that cross cells of nested grid diagrams against the
  nested grid's restored top label, as Go does after injecting nested
  layouts, instead of the cell placeholder label.
- Dagre no longer shifts nested layouts right when an inner container border
  sits left of the last one: like Go's dagro, only each container's last
  border pair sets the layout's left edge.
- Edges into large grid diagrams are routed in Go's unshifted frame, fixing
  0.001 px route differences on many dagre and ELK grids (some remain).
- PNG renders of multi-board documents and `--target` boards rewrite board
  links as SVG does, so the PNG link appendix shows `../index.png` instead of
  `root`.
- Invalid `--font-*` files report Go's messages, in Go's check order
  (incomplete table directory, invalid table, checksum error).
- MCP server: `check` reports source warnings with Go's summary, `render` logs
  them to stderr, and inline previews embed icons as base64 data URIs with
  Go's warning on failure.
- LaTeX labels with an unbraced command as a superscript or subscript
  argument, as in D2's doubled-backslash style (`e^\\pi`, `\\int_0^\\infty`,
  `x^\\alpha`), now render Go's "Missing open brace for superscript/subscript"
  error box instead of a formula, as mathjax-go does.
- Labels in Indic and other complex scripts (Hindi, Bengali, Telugu,
  Malayalam, Gujarati) are measured with Go's grapheme clusters (uniseg,
  Unicode 15.0), so their shapes are sized as in Go. The unicode-segmentation
  and unicode-width dependencies are gone.

### Changed

- The README, `docs/BENCHMARKS.md` and the npm package README report a
  benchmark rerun against Go D2 v0.10.1 on Linux arm64. Rows over Go on the
  whole corpus drop from 73 to 22, all TALA SVG and TXT wall time at most
  1.13x (was 1.19x); no PNG row now peaks above Go's memory and no GIF row is
  slower. Known gap: the MCP `storyboard` tool still errors on valid documents.
- TALA placement and routing do less copying and allocation (shared owner
  score sessions, boxed symmetry workspaces, borrowed label boxes and search
  guards): 0.4-2% faster wall time on the gate boards, byte-identical output
  on amd64 and arm64.
- ELK layout on large diagrams runs 9-19% faster: indexed port sides,
  node positions and self-loop groups replace per-node edge scans, the bend
  spatial index filters by stored bounds, and model-order comparisons
  memoise layer lookups. Output is byte-identical.
- Dagre cross-rank spacing uses Go's indexed, axis-sorted shifter instead of a
  quadratic scan, cutting large service diagrams (400 nodes) from about 1.6x
  Go's wall time to parity.
- ELK layout of large diagrams is up to 3.6x faster: model-order preservation
  uses elk-go's bitset transitive order instead of rebuilding ordered sets on
  every comparison.
- PNG export uses less memory on wide diagrams. The renderer reuses one band
  canvas, as Go does; the encoder takes rendered bands without copying them;
  and bands over 8 MiB are encoded on the rendering thread, keeping one band
  instead of two. On the PNG corpus, rows using more memory than Go drop from
  65 (up to 1.50x, `slow_grid` and `grid_oom`) to 8 (at most 1.04x) on a
  development VM, and to none in the release benchmark; median wall time
  improves. Output is unchanged.
- Animated GIF export of small diagrams is up to 2x faster: GIF color
  quantization skips the palette search and error diffusion for pixels whose
  color maps exactly to a palette entry, and counts palette slots without a
  hash lookup per pixel. Output is unchanged.
- `d2_rs_raster::render_bands` now passes `&mut NrgbaImage`; a consumer may
  swap another buffer into `band.pix` to take the pixels.

## [0.1.13] - 2026-12-05

Matches Go D2 v0.10.1, as 0.1.12 does; the code is unchanged. Crates, the
npm package, prebuilt binaries and Windows installers.

### Changed

- The README, `docs/BENCHMARKS.md` and the npm package README report
  benchmarks rerun against Go D2 v0.10.1 on Linux arm64. Across every e2e
  case and output format d2-rs is still faster and smaller on the median
  (0.25-0.48x wall time, 0.66-0.83x peak memory), but 73 of 5,382 rows are
  now over Go on one measure: 25 mid-size TALA SVG and TXT boards are up to
  1.19x Go's wall time, 2 small TALA GIF boards up to 1.29x, and 46 PNG
  exports of grid-heavy boards up to 1.51x Go's peak memory while still
  taking well under half its time.
- In WASM, d2-rs takes 0.36-0.38x `d2js`'s total wall time and starts in
  about 48 ms against 283 ms.

### Fixed

- 0.1.12 called the WASM module much larger than upstream's. It is about
  60% of v0.10.1's `d2js` (28.9 MB raw and 6.3 MB Brotli against 48.0 and
  8.9 MB); only the TinyGo build planned on upstream `master` (a 12 MB raw,
  4.1 MB Brotli budget) would be smaller.

## [0.1.12] - 2026-12-04

Matches Go D2 v0.10.1 (the pin in
[`reference-manifest.json`](reference-manifest.json)), not the `master`
commit of earlier releases. Crates, the npm package, prebuilt binaries and
Windows installers.

### Changed

- Resynced to D2 v0.10.1: the upstream pin, shared SVG serialization,
  WOFF2 fonts, annotation marks, hyphenated `sql-table`, `stored_data`,
  primary-key and foreign-key target names, composite primary keys, shared
  connection shafts and step-shape borders, and highlight link labels.
- TALA follows v0.10.1: compact placement, hierarchy track separation, the
  retained predecessor layout and the edge-scoring changes.
- Sequence diagrams v2 are dispatched, laid out and exported as in v0.10.1.
- Animated output follows v0.10.1: one merged video and GIF path, the
  display clock, RGBA GIF frames, connection icons and fractional motion.
- `--version` prints both versions, for example `v0.1.12 (d2 v0.10.1)`.
- TALA is faster: single-seed runs of the three benchmark diagrams take
  0.94-1.02x Go v0.10.1's wall time and 0.74-0.99x its peak memory, with
  byte-identical output. Release builds use no profile-guided optimization.
- Go got much faster in v0.10.1. d2-rs was well ahead of Go v0.10.0's TALA,
  and is now roughly level with v0.10.1: most single-seed rows are slightly
  faster than Go, and default multi-seed runs are within about 3%, since
  Go's garbage collector uses idle cores. Beating v0.10.1 by a wide margin
  will take further structural refactors, mainly laying out scopes directly
  on the shared node arena instead of copying them.

### Fixed

- Edge labels at an offset position report the route segment they sit on,
  as Go does; arm64 had returned the first segment.
- Every output checked against Go v0.10.1 matches on amd64: 957 e2e
  boards, 906 CLI and 65 WASM differential cases, 2,766 mutated inputs and
  840 animation cases. On arm64 the e2e boards, the mutated inputs and the
  oracle test tier match as well.

### Known gaps

- The WASM module is larger than the 12 MB raw, 4.1 MB Brotli budget of
  the TinyGo build planned on upstream `master` (after v0.10.1). It is not
  yet size-optimized (no `wasm-opt`, no size profile).

## [0.1.11] - 2026-11-17

Matches Go D2 `master` at 6a7b48378, as 0.1.0 does. Crates, the npm
package, prebuilt binaries and Windows installers.

### Fixed

- Sequence actors declared in several maps merge classes, styles and labels
  in Go's order, and an empty label with a zero size is sized as Go sizes it.
- Dagre self-loops, sequence-group heights and outside-label clipping, ELK
  nested padding, and several TALA placement causes (outside labels, step
  and vessel directions, cluster flips, unpositioned nodes) match Go.
- Invalid colors report the error Go's color parser returns; Raku code that
  crashes Go's lexer gives Go's error in raster exports.
- Custom fonts are used in `--sketch` and `--isometric` output.
- CLI flag parsing, flag/environment/config precedence, board output paths,
  TXT wildcard targets and `d2 play` follow Go's CLI.
- The raw WASM exports return Go's response envelope and escaping;
  `getBoardAtPosition` and `getRefRanges` report Go's errors and positions.
- `--debug` and `$DEBUG` print the same debug output as Go, including in
  watch mode.
- Multi-board text (`.txt`) output sizes each board's canvas as Go does.
- A custom `--font-mono` font changes only Markdown code, as in Go.
- lab(), lch(), oklab(), oklch() and other functional colors use Go's exact
  arithmetic on each architecture.
- More Dagre, ELK and TALA layouts match Go, including self-loops in
  containers and child boards, nested sequence diagrams, and steps.

## [0.1.10] - 2026-11-15

Matches Go D2 `master` at 6a7b48378, as 0.1.0 does. Prebuilt binaries and
Windows installers on GitHub only; crates and the npm package went from
0.1.9 to 0.1.11.

### Fixed

- Inline (`data:`) raster images in PNG, PDF, PPTX and GIF export are
  checked as Go checks them: a PNG with a generic MIME type is accepted, and
  a corrupt image reports Go's error.
- Lossy WebP images with transparency keep Go's 16-bit color precision in
  raster output, so their pixels match Go.
- On arm64 Linux and macOS, boards with emoji render up to 2.6x faster:
  font asset hashing uses the CPU's SHA-256 instructions, as Go does.
- Multi-board PDFs write their images and image list in an order Go can
  produce. They were ordered by width, which Go only does with catalog
  sorting on; D2 leaves it off.

## [0.1.9] - 2026-11-14

Matches Go D2 `master` at 6a7b48378, as 0.1.0 does. Crates, the npm
package, prebuilt binaries and Windows installers.

### Fixed

- `--isometric` GIF export renders the static scene once and redraws only
  moving packets per frame, as Go does: a small board drops from 54 s to
  about 1 s (Go: 2.4 s), with byte-identical output.
- `--isometric` GIFs are now byte-identical to Go's: they are encoded as Go's
  `image/gif` does (header, color table, frame blocks and LZW data), and a
  long GIF render no longer prints repeated `compiling & running layout
  algorithms...` lines after layout has finished.
- TALA: deeply nested diagrams no longer crash with a stack overflow. More
  than 256 levels of nesting, or more than 10,000 objects, now fail at once
  with Go's error instead of running for minutes.
- Windows: the CLI reserves an 8 MiB main-thread stack, so deeply nested
  diagrams no longer overflow Windows' 1 MiB default.
- Dagre: a grid cell whose label is blank (`" "`) keeps Go's label spacing;
  it was drawn 5 px too high.
- Sequence diagrams whose actors contain grids keep curved edges inside the
  grid, and TALA reports Go's error for their empty spans.
- `--tala-seeds` given more than once now adds to the list, as Go does, and
  accepts `0x`/`0o`/`0b` values. The `D2_TALA_SEEDS` environment variable,
  which Go ignores, no longer affects TALA.

## [0.1.8] - 2026-11-13

Matches Go D2 `master` at 6a7b48378, as 0.1.0 does. Crates, the npm
package, prebuilt binaries and Windows installers.

### Fixed

- TALA: a diagram with connected `shape: step` nodes and any grid, sequence
  diagram or `near` object no longer fails with "has no complete route".
- TALA: repeated edges between step shapes inside a container no longer fail
  with an internal invariant error.
- TALA: placement of container children, nested grids inside grid cells, and
  step sequences (position, labels, crossing counts) now matches Go.
- TALA: a step with an outside label or an icon position is rejected with
  Go's error instead of rendering.

### Changed

- Builds and CI use Rust 1.100.0. The minimum supported Rust version stays
  1.98.1. Dropped unused dependencies (`zune-jpeg`, `unicode-bidi-mirroring`)
  and the redundant `homepage` manifest field.

## [0.1.7] - 2026-11-11

Matches Go D2 `master` at 6a7b48378, as 0.1.0 does. Crates, the npm
package, prebuilt binaries and Windows installers.

### Fixed

Two new differential sweeps (`scripts/shape-trace-differential.py` and
`scripts/graph-differential.py`) render seeded ordinary diagrams with Go and
d2-rs on every engine. They found these differences from Go, now fixed:

- Ovals with only `width` or only `height` set ignored Go's 3:1 aspect limit
  on the label fit, so a long or tall label gave the wrong size.
- Dagre: opposing edges between one pair of nodes, one labeled, after an
  unrelated node, ordered their routes differently.
- Dagre: `label.near: center-left`/`center-right` on objects inside
  containers, and outside label positions on containers, lost Go's side
  spacing and shifted the diagram.
- ELK: labeled edges next to SQL-table ports were spaced 40 px apart
  instead of 5; edges into a grid cell with a label wider than the cell
  stopped short.
- Grid cells holding a 3D hexagon were 8 px taller on every engine.
- TALA: edges with only a source arrowhead were ranked backwards; labels
  that TALA scales up kept their old spacing; `near` objects used unscaled
  label sizes; edges crossing out of a root grid were routed before `near`
  objects and restored in the wrong order.

On 12 seeds x 300 generated diagrams, dagre and ELK now match Go on every
case on arm64 and x86-64, and TALA on 3,595 of 3,600.

### Changed

- Dagre and ELK clip edges with the Go-exact shape tracer that TALA uses;
  the older approximation is gone (no output change found).
- 101 oracle fixture outputs that nothing read since the legacy renderer
  was removed are retired, with reasons in `docs/fixture-retirements/`.

## [0.1.6] - 2026-11-11

Matches Go D2 `master` at 6a7b48378, as 0.1.0 does. Prebuilt binaries and
Windows installers only: the code is unchanged from 0.1.5, so the crates and
the npm package stay at 0.1.5.

### Added

- Windows installers on GitHub releases, `d2-rs-<version>-windows-amd64.msi`
  and `-windows-arm64.msi`. Unlike Go D2's per-machine MSI
  ([d2lang/d2#2941](https://github.com/d2lang/d2/issues/2941)), they install
  for the current user by default, with no administrator rights, into
  `%LOCALAPPDATA%\Programs\d2-rs` and the user `PATH`; choosing all users in
  the installer (or `ALLUSERS=1` with `msiexec /qn`) installs into
  `Program Files\d2-rs` and the system `PATH`. The release workflow builds them
  with WiX 7 from the packaged archives, checks every installed file against
  the archive, and installs and uninstalls each one in both scopes as a test.

## [0.1.5] - 2026-11-11

Matches Go D2 `master` at 6a7b48378, as 0.1.0 does. Crates, the npm
package and prebuilt binaries.

### Added

- Prebuilt `d2-rs` binaries on GitHub releases, for the platforms Go D2
  ships: Linux, macOS and Windows on amd64 and arm64. They are packaged like
  D2's archives (`d2-rs-<version>-<os>-<arch>.tar.gz`, with `bin/`, license,
  notices, README and a `make install` Makefile) and listed in `SHA256SUMS`.
  `.github/workflows/release.yml` builds them on every `v*` tag; v0.1.4 got
  them retroactively.
- Tag pushes no longer rerun the CI test matrix, which already ran on the
  tagged commit's branch push.

### Changed

- The native CLI is 24% smaller: 37.4 MB stripped on Linux arm64, down
  from 49.2 MB (Go's `d2` is 40.8 MB), and 43.1 MB on x86-64, down from
  56.6 MB. Release builds use fat LTO, stable sorts and graph lowering
  share code instead of copying it per comparator or text measurer, and
  PNG, PDF and PPTX are rendered from Go's scene path, which drops the
  earlier SVG renderer and the usvg/resvg stack from the binary. Output
  is unchanged; PNG, PDF and PPTX export is up to 25% faster.
- `D2_RS_SVG_RENDERER=legacy` no longer selects the earlier native SVG
  renderer; SVG output always uses the d2svg port, as it has by default.

### Fixed

- TALA on x86-64: edges ending on non-rectangular shapes (cloud,
  cylinder, person and others) traced the shape border with fused
  multiply-add, as on arm64; they now follow Go's unfused amd64
  arithmetic.
- TALA: a panic while routing edges returns Go's "TALA edge routing
  failed due to an internal invariant" error instead of unwinding.

### Changed

- `d2-rs --version`, `d2-rs version` and the `--help` header report d2-rs's
  own release (such as `v0.1.5`) instead of the Go D2 version it matches
  (`v0.9.0`). Output metadata (SVG `data-d2-version`, PNG EXIF) still carries
  `v0.9.0`, so rendered files stay byte-identical with Go's.

## [0.1.4] - 2026-11-09

Matches Go D2 `master` at 6a7b48378, as 0.1.0 does. Crates only; the npm
package stays at 0.1.3, which is unaffected.

### Security

- `zip` is now only a test dependency of `d2-rs-export`, so published
  crates no longer depend on it (0.1.3 required `zip` 6.0.0, which has
  published security advisories, though d2-rs never called it at runtime: PPTX output
  uses the Go-ported writer).
- `rustls` 0.23.46 for remote icon fetching.

## [0.1.3] - 2026-11-09

Matches Go D2 `master` at 6a7b48378, as 0.1.0 does.

### Fixed

- Isometric SVG export was up to 50x slower than Go on grid-heavy boards
  (Fulcro RAD 6.6 s against Go's 0.4 s). Numbers are formatted in one pass
  and grid cells share the document's assets instead of copying them, as
  in Go; every isometric board in the benchmark now runs faster than Go.
- TALA: the 400-node fan-out error path, long labels and fan-out memory are
  now at or near Go (1.07x, 1.00x and 1.005x), and the 80,000-edge board
  uses 10% less memory. Placement trees no longer search the whole tree
  per node, and the TALA call site borrows the graph instead of copying
  every edge.
- About 40 layout and rendering differences found by fuzzing every engine
  and output format against Go, including:
  - Markdown: empty headings missing from PDF, raw inline HTML, HTML tag
    names, form feeds in labels and a parser hang.
  - Text: zero-width joiners and mixed-script labels in PNG, PDF and PPTX;
    small Unicode and emoji runs in PNG.
  - Sketch mode in PNG: ellipses, shadows and multiline class labels.
  - TALA: nested and wrapper containers, ancestor edges, cloud and circle
    containers, grids, classes and routing.
  - ELK: self-loops inside containers and on SQL table columns, zero-height
    grids, nested sequence diagrams and cloud shapes.
  - Dagre: edges leaving a container toward the same node, and several PNG
    and SVG layouts.
  - Class cycles report the first back-edge only; the CLI prints Go's
    `info:` line before compile errors.
- Layouts found by checking every small graph against Go:
  - Dagre: children of a container that are each fed from outside no
    longer overlap (`p -> k.a` with `q -> k.b`); parallel labeled edges
    with a self-loop inside a container keep their labels next to the
    nodes. Over 500,000 enumerated small graphs match Go.
  - ELK: edges crossing nested containers, parallel labeled edges with a
    self-loop, content bounds, compound and root loops and negative
    coordinates. All 2,750,800 canonical five-node graphs with three or
    four edges match Go.
  - TALA: dense graphs (an 80-node network, 40 nodes in six containers),
    hierarchy eligibility, clustered containers and nested routes. The
    80-node network with `--tala-seeds 3` now takes 7.1 s against Go's
    9.2 s (16.3 s before).
- Negative `width` and `height` are rejected as in Go; a capitalised
  reserved key such as `Shape:` gives Go's errors.
- Custom fonts: `--sketch` measures labels with the user's font, each
  role keeps its own face in PNG, and Markdown uses custom faces as in Go.
- PNG: gradient edge strokes and gradient font colors in sketch mode and
  dark themes match Go.
- Output files get Go's permission bits for every format.
- npm package: one copy of the WebAssembly payload instead of two (30 MB
  smaller), loaded once in Node; correct types for Node CommonJS and ESM
  and for `@d2-rs/wasm/raw`. It no longer ships stale files from earlier
  builds.
- Published crates no longer include internal test fixtures; README links
  work on crates.io and npm, and the README names the crates to use as a
  Rust library.

### Known issues

- TALA: per-seed routing memory is still slightly above Go's, a 400-node
  fan-out reaches its error at about 1.07x Go's wall time, and an
  80,000-edge board peaks at about 1.33x Go's memory.
- The native CLI binary is about 1.2x the size of Go's.

## [0.1.2] - 2026-11-07

### Changed

- Documentation only: the README and the npm package README give the
  `cargo install d2-rs` and `npm install @d2-rs/wasm` commands and the
  current known issues. No code changes from 0.1.1.

## [0.1.1] - 2026-11-07

Matches Go D2 `master` at 6a7b48378, as 0.1.0 does.

### Fixed

- Windows: the default test tier passes and all 944 e2e boards match Go on
  native MSVC and under Wine. Imports across drives, path spelling in
  diagnostics and Windows file errors follow Go, and Go-matching math
  replaces C library results that differ on Windows. Files with CRLF line
  endings render as in Go.
- TALA: boards with many edges ran up to 1.7x slower than Go because seeds
  waited for each other to route; every seed now routes at once, as in Go.
  Parallel edges, nested boards and class diagrams use less CPU or memory,
  and the 200-node nested work-limit error matches Go.
- PNG: right-to-left override text, short `cylinder`, `callout` and
  `c4-person` shapes, `--scale=0.05`, and malformed PNG icons (now rejected
  as Go does) match Go.
- Layout and error cases found by fuzzing: glob-applied circle containers,
  `near` on the root board, repeated grid dimensions, inline HTML in
  Markdown, TALA containers with explicit widths, nested sequence diagrams,
  four LaTeX line-break cases and several error messages.
- Faster PNG export of shadows, double borders, gradients and long Markdown.

### Known issues

- TALA: a 200-node fan-out peaks at about 1.05× Go's memory now that every
  seed routes at once; long labels at 100 nodes run about 1.22× Go wall; a
  400-node fan-out takes 0.36 s to reach the same error Go reports in 0.04 s.
- The native CLI binary is about 1.2× the size of Go's.

## [0.1.0] - 2026-11-06

### Added

- First release: a Rust port of the D2 toolchain, matching Go D2 `master` at
  6a7b48378 (2026-10-11), including its bundled TALA layout engine.
  - The compiler, formatter and editor helpers (`d2oracle`, `d2lsp`).
  - The Dagre, ELK and TALA layout engines, grids, sequence diagrams and
    `near` placement.
  - SVG, sketch and isometric rendering; PNG, PDF, PPTX, GIF and ASCII
    export; Markdown, code highlighting in every Chroma language, and LaTeX.
  - The `d2-rs` command line (`cargo install d2-rs`) and the `@d2-rs/wasm`
    WebAssembly package for Node and browsers.
- Byte-identical output with the pinned Go D2 on all 944 upstream e2e golden
  boards, upstream's `e2etests-cli` suite, the oracle test tier on arm64 and
  x86-64, and the Go-vs-Rust differential harnesses.
- Faster than Go D2 with lower peak memory on every upstream e2e case in
  every output format ([benchmarks](docs/BENCHMARKS.md)).

### Known issues

- Gaps found beyond upstream's test corpus, all listed in
  [STATUS.md](docs/STATUS.md#beyond-the-upstream-corpus): right-to-left
  text, combining marks and short `cylinder`, `callout` and `c4-person`
  shapes in PNG; `--scale=0.05` in PNG; a few error-message details; four
  LaTeX inputs and one Markdown case; TALA's time and memory on large
  boards.
- The native CLI binary is about 1.2× the size of Go's.
- Windows builds but is not qualified against Go: imports across drives,
  path separators in diagnostics and one TALA layout differ in tests.

[Unreleased]: https://github.com/nelsonjchen/d2-rs/commits/main
[0.1.14]: https://crates.io/crates/d2-rs/0.1.14
[0.1.13]: https://crates.io/crates/d2-rs/0.1.13
[0.1.12]: https://crates.io/crates/d2-rs/0.1.12
[0.1.11]: https://crates.io/crates/d2-rs/0.1.11
[0.1.10]: https://github.com/nelsonjchen/d2-rs/releases/tag/v0.1.10
[0.1.9]: https://crates.io/crates/d2-rs/0.1.9
[0.1.8]: https://crates.io/crates/d2-rs/0.1.8
[0.1.7]: https://crates.io/crates/d2-rs/0.1.7
[0.1.6]: https://github.com/nelsonjchen/d2-rs/releases/tag/v0.1.6
[0.1.5]: https://crates.io/crates/d2-rs/0.1.5
[0.1.4]: https://crates.io/crates/d2-rs/0.1.4
[0.1.3]: https://crates.io/crates/d2-rs/0.1.3
[0.1.2]: https://www.npmjs.com/package/@d2-rs/wasm/v/0.1.2
[0.1.1]: https://crates.io/crates/d2-rs/0.1.1
[0.1.0]: https://crates.io/crates/d2-rs/0.1.0
