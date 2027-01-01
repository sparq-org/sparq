<!-- [FABLE-5] sq-hmd7l.15 — the jsonld-bench comparative suite (epic sq-hmd7l). -->
# bench/jsonld — JSON-LD comparison (conformance table + gated throughput)

Two comparable dimensions for sparq's JSON-LD 1.1 processing vs **jsonld.js** and
**titanium-json-ld** (both registered in [`bench/competitors.json`](../competitors.json)):

1. **Conformance pass-rate table** — sparq's MEASURED W3C suite counts vs the peers'
   PUBLISHED results, pinned with provenance URL + date (never estimated):
   [`conformance-peers.json`](./conformance-peers.json), rendered with the
   comparability caveats in
   [`research/gap-jsonld-2026-07.md`](../../research/gap-jsonld-2026-07.md).
2. **Throughput** — expand / flatten / compact / toRdf docs/s + MB/s on the vendored
   fixtures (WebDataCommons-shaped schema.org docs + a ~100-term context-heavy doc, all
   synthetic), and on request on large generated and real documents.

**INVARIANT (load-bearing): no throughput row without output-equality agreement.**
Every engine's output must pass, per (fixture, op), *before* its timing is emitted:
expand → deep-equality under the conformance comparator (`json_ld_equal` — the SAME
comparator the W3C ratchet trusts, `sparq_conformance::jsonld_bench`); flatten/toRdf →
canonical-RDF-dataset equality (blank-node-blind); compact → round-trip losslessness
(`reparse(compact(D, ctx)) ≡ D`). Failures are recorded exclusions, never silent drops.

## Run it

```sh
cargo build --release -p sparq-conformance --features jsonld-suite --example bench_jsonld
bash bench/jsonld/run.sh --smoke     # offline, sparq-only, self-asserting (exit 1 on drift)
bash bench/jsonld/run.sh --gather    # + peers (gather-only, never committed deps)
```

Smoke mode is the default. Set `BENCH_JSONLD` to use a different example binary.
It checks expand deep-equality vs the vendored jsonld.js-generated
expectations, flatten/toRdf dataset-equality, compact losslessness, the deterministic
anchors in [`expected.tsv`](./expected.tsv), the same four operations on a small generated
document, and a NEGATIVE self-test (the comparator must be able to say NO — the gate is
proven non-vacuous on every run).

`--gather` runs the smoke checks first, then calls [`gather.py`](./gather.py)
with `--iters 50 --warmup 5` by default. For jsonld.js, install `jsonld` in a
scratch directory and pass `--node-path` with its `node_modules` path after
`--gather`. For Titanium, set `TITANIUM_CP` pointing
at the five pinned jars (see [`scripts/bench-adapters/jsonld_adapter.py`](../../scripts/bench-adapters/jsonld_adapter.py)).
Two options add corpora that are too large, or not ours, to commit. Both land in
`bench/jsonld/corpus/`, which git ignores:

```sh
bash bench/jsonld/run.sh --gather --node-path DIR --products 1000,10000 --samples
```

- **`--products N,N`** generates one `@graph` document for each size, with coerced and
  language-tagged values, lists and nested blank nodes. [`corpus.py`](./corpus.py) writes the
  expected expansion and dataset from the same records, without a JSON-LD processor.
- **`--samples`** downloads the examples that schema.org publishes and its vocabulary, at a
  pinned commit with checksums. They are real documents with a context given by URL. Every
  engine gets that context from memory, as text. There is no expected output, so a document
  counts only if sparq and jsonld.js agree on it. The envelope lists the others by line. The
  Titanium adapter does not read these corpora yet.

Envelopes land in `bench/competitor-results/` (git-ignored) with env metadata; all
timings are advisory wall-clock — work-box numbers are NON-canonical and never
transcribed into committed markdown.

## Honest caveats

- **Web Data Commons publishes no JSON-LD.** Its corpora are the N-Quads extracted from the
  pages, so the real documents here are the examples of schema.org instead.
- **Context caching differs.** jsonld.js keeps a processed context if its loader marks it as
  static, and the adapter does. The rows of the small real documents show mostly that.
- **compact compares different pipelines at the same task**: sparq = toRdf +
  RDF-writer compaction (`graph_to_jsonld_compact`); peers = the W3C document-level
  Compaction Algorithm. The shared gate is round-trip dataset losslessness; every
  emitted compact row carries this caveat in its envelope.
- **Expected outputs' provenance**: `fixtures/expected/*` were generated with
  jsonld.js 9.0.0 (npm, Node v20) on 2026-07-11 and cross-checked three ways at
  authoring time (sparq ≡ jsonld.js ≡ titanium-json-ld 1.7.0 on every fixture × op).
- Flattened expectations are compared dataset-level, not deep-equality: engines mint
  different (both spec-valid) blank-node labels for anonymous nodes.
- Conformance table caveats (denominator drift across suite snapshots; sparq's
  compact/frame use a round-trip oracle): see `conformance-peers.json` `_comment`.

## License

MIT (workspace license; fixture documents are synthetic and carry no upstream text).

## Comparing Graph ingest with a baseline

On Linux with the wasm target and matching `wasm-bindgen` CLI installed, run
`python3 bench/jsonld/ingest/run.py --baseline origin/main --nodes 1000000 > /tmp/ingest.json`.
Keep this generated output outside the repository. The script copies the tracked
files of the baseline commit and of the working tree, and builds the Graph loader
and wasm exports of each. Neither build installs a document loader.

The probe checks every generated triple after timing. Small documents use
warmed `Graph::load_str` batches in alternating paired processes. The latency
decision uses a percentile bootstrap interval for the median paired
current/baseline ratio. `latency_pass` requires its upper endpoint to be at most one. Check this field
and `reader_sample_pass` in the JSON. A false value does not set the exit code.
The file comparison times `Graph::load_reader` with a configurable number
of distinct subjects and reports throughput and Linux peak resident memory.
Timeouts and process failures are recorded separately. The address-space
ceiling is conservative relative to resident memory. The wasm measurement
uses the `release-wasm` profile, the `jsonld` feature and web bindings.
