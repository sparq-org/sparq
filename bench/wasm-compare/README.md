# wasm-compare — sparq WASM vs the JS/WASM RDF ecosystem

<!-- [FABLE-5] sq-hmd7l.17 — competitor half of the wasm-compare suite,
     layered on the sq-3ul2n.1 browser harness in ./browser/. -->

Build the web bundle first with `npm ci --ignore-scripts` at the repo root,
then `npm run build:wasm` in `js/`. For `--browser`, run `npm ci` and
`npx playwright install chromium` in `browser/`. From `bench/wasm-compare/`:

```sh
bash run.sh --bundle-only    # (a) DETERMINISTIC bundle bytes: sparq vs oxigraph npm
bash run.sh                  # (a) + (b) Node-runtime latency comparison
bash run.sh --browser        # (b) also in-browser via headless Chromium
bash run.sh --quick          # smoke tier for the latency stage
bash run.sh --corpus sp2b    # (b) on the data and queries of bench/sp2b (or watdiv)
```

**(a) Bundle bytes — the deterministic, canonical-capable metric** (`bundle.mjs`).
Compares the shipped `@sparq-org/sparq` web bundle against
`npm pack oxigraph@<pin>`. It records the tarball SHA-256 at gather time.
A missing local bundle or failed pack stops the run before latency testing.
Raw `.wasm`/glue byte counts need no quiet box. Gzip-9 sizes are informative.
Caveat: shipped-artifact vs shipped-artifact — each engine's default published
feature set, not an equalized feature matrix. The pre-bindgen sparq artifact
is separately ratcheted by `scripts/ci-bench.sh` `wasm_bundle_bytes`
(deliberately untouched by this suite).

**(b) Cross-library latency — advisory, oracle-gated** (`browser/compare.mjs`).
Layers competitor columns onto the sq-3ul2n.1 harness workload (same
generators, query shapes, and expected-row-count formulas from
`browser/workload.mjs` — see [`browser/README.md`](./browser/README.md)):

| column | stack | runtimes |
|---|---|---|
| `sparq` | shipped `@sparq-org/sparq` web bundle | node, chromium |
| `oxigraph` | official `oxigraph` npm WASM (node + web builds) | node, chromium |
| `n3js-quadstore` | N3.js parse + quadstore(memory-level) + quadstore-comunica SPARQL | node only (browser needs a bundler — skipped WITH NOTICE) |

Node columns run one library per fresh child process; chromium columns run
one library per fresh headless browser. **INVARIANT:** no latency row without
row-count agreement — every query is checked against the deterministic
expected count before its timing row is emitted, and the orchestrator
re-checks counts across libraries/runtimes (divergence → exit 1). With
`--corpus` the counts are those of the suite's own `expected-rows.tsv`. Missing
competitor packages skip WITH NOTICE (exit 0), never fabricate.

Competitor packages are **gather-only installs** (never committed) — the
pinned command lives in `browser/compare-workload.mjs` (`INSTALL_HINT`) and
`bench/competitors.json`; run it inside `browser/` with `--no-save`.

Every latency number is ADVISORY / NON-CANONICAL (repo rule: no hard-coded
performance numbers); envelopes land in git-ignored `results/` dirs.
First-read gap record: `research/gap-wasm-2026-07.md`.

## Cross-commit runtime timings

A full `scripts/ci-bench.sh` run passes the freshly built, stripped
`release-wasm` module from the bundle size measurement to [series.mjs](series.mjs).
Node calls its synchronous store exports directly, before JS packaging or the
unstripped SIMD probe. Module compilation and corpus generation happen once,
outside the timers. Missing Node or a missing target skips these timings with
a diagnostic.

The probe reuses [the browser workloads](browser/workload.mjs) with 5,000
entities for each load and runs the star and age-filter queries on the
Turtle store. It checks every store size and result row count, including
warmup. The median of five timed calls gives the cost per loaded triple or
per query, including the return of the result string.

Run from the repository root.

```sh
cargo build --locked --profile release-wasm -p sparq-wasm --target wasm32-unknown-unknown
node bench/wasm-compare/series.mjs "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release-wasm/sparq_wasm.wasm"
node --test bench/wasm-compare/series.test.mjs
```
