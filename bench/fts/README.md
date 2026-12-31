<!-- [OPUS-4.8] sq-ustq — full-text-search benchmark suite. Design: research/capability-benchmark-program.md §3.4. -->
# Full-text-search suite

The FTS analogue of the LUBM / SHACL template: an **overview** dashboard row, a
**self-asserting deterministic gate** (regression alerts), and a **competitor** comparison
surface. It times the `sparq-text` index methods behind the `text:` predicates
(`text:matches` AND, `text:matchesAny` OR, prefix `foo*`, `text:phrase`,
`text:near` proximity/slop).

## Two axes (design §3.4)

1. **Latency axis (engine surface)** — `crates/sparq-text/examples/bench_text.rs` over N
   synthetic 8-word literals (a ~10k-term Zipf-skewed vocabulary, deterministic seed),
   loaded into a sparq `Graph`, positions-enabled BM25 index, AND / OR / prefix / phrase /
   near query latency. Per-commit corpus N=100000 (sub-5s); the design's **1M**-literal
   axis is the heavy/latency tier (`bench/fts/gen.sh 1000000`).
2. **IR-quality axis (BEIR)** — Recall@100 / nDCG@10 on a small BEIR cut (SciFact /
   TREC-COVID) loaded as RDF literals vs qrels, emitted as **deficits** (`1 - metric`,
   G4). **Status: WIRED as a GATHER/DOWNLOAD step** (sq-1fz0) — see *BEIR IR-quality
   axis* below. The BEIR corpus is not redistributable in-repo, so it is a download-step
   (gather / nightly), **not** a committed per-PR gate. `scripts/ci-bench.sh` runs the synthetic suite on main
   or when `GITHUB_REF` is unset.

## Data substrate

`bench/fts/gen.sh [N] [seed]` is a thin **parameter source** — the corpus is synthetic and
generated **in-process** by `bench_text` from a deterministic seed, so there is no external
generator (no rapper/javac) and nothing to materialise on disk. It echoes the two pinned
corpus parameters (N then seed) the way LUBM's `gen.sh` echoes its two artifact paths.

Per-commit tier: `N=100000, seed=0`. Heavy/latency tier: `N=1000000` (the design's
1M-literal axis; advisory timing only).

## Workloads

`bench_text` draws the fixed 200-query set from a separate seed. Each workload
uses the same term pairs. Query time is the best batch time divided by the
number of pairs. Build time is the fastest index build across the iterations.

| Workload | Predicate | Count meaning |
|---|---|---|
| `and_terms` | `text:matches "a b"` | docs containing BOTH terms (AND) |
| `or_terms` | `text:matchesAny "a b"` | docs containing AT LEAST ONE term (OR) |
| `prefix4` | `text:matches "abcd*"` | docs matching the 4-char prefix of term a |
| `phrase` | `text:phrase "a b"` | docs with a, b adjacent and in order |
| `near_slop2` | `text:near "a b"` (slop 2) | docs with a, b in order within gap 2 |

Plus the index footprint:

| Metric | Meaning |
|---|---|
| `bytes_per_doc` | `index.heap_bytes() / index.len()` truncated to an integer |

## Deterministic gate (HARD) vs timing (ADVISORY)

`run.sh` is the self-asserting entry point (the LUBM pattern). It runs `bench_text` on the
pinned corpus and **asserts, per workload, the `count` column vs `expected.tsv`, exit 1 on
any drift**:

- **the query hit counts** (`and_terms` / `or_terms` / `prefix4` / `phrase` / `near_slop2`)
  — total hits summed over the fixed query set in `expected.tsv`.
- **`bytes_per_doc`** — the integer index footprint per document (the FTS analogue of
  `store_bytes_per_triple`; runner-noise-immune, integer-exact).

The constants in `expected.tsv` were **derived by running `sparq-text`** on the pinned
corpus (not guessed); the header records the monotonicity cross-checks
(`phrase <= near_slop2 <= and_terms`, `or_terms >= and_terms`, `prefix4 >> or_terms`).

Only `fts_bytes_per_doc` also has a `mode:"auto"` entry in `bench/perf-baseline.json`.

The ci-bench hook harvests one
`text_<workload>_us` per query workload (`text_and_terms_us` / `text_or_terms_us` /
`text_prefix4_us` / `text_phrase_us` / `text_near_slop2_us`) plus `text_build_s` into the
dashboard. They have no floor in `scripts/perf-gate.py`. On main,
`scripts/bench_hardzone.py` separately checks timings against published history.

## Running it

```sh
cargo build --release -p sparq-text --example bench_text
bench/fts/run.sh                       # self-asserting: exit 1 on any count drift
# heavy/latency tier (advisory timing, 1M literals):
target/release/examples/bench_text 1000000 0 3
```

`run.sh` accepts `FTS_N`, `FTS_SEED`, `ITERS` (default 3) and `BENCH_TEXT`.
It always checks the pinned corpus counts, so use the binary directly for other sizes.

`bench_text` emits, per workload, the same `name<TAB>count<TAB>us` 3-column contract the
ci-bench hook consumes (`sparq-text` is the *isolated* FTS crate — not a `sparq-cli`
dependency — so the runner is a crate `--example`, not a CLI subcommand).

A trailing `--json <path>` additionally writes the same rows (deterministic `count` +
advisory `us`) as a dependency-free JSON document (sq-ghjc) — STDOUT stays the pure TSV
`run.sh` parses, so the flag never disturbs the hard count gate:

```sh
cargo run --release -p sparq-text --example bench_text -- 100000 0 3 --json fts-results.json
```

## Competitors

**Be honest: Solr / Elasticsearch are NOT SPARQL competitors** (no RDF/SPARQL surface; RDF4J
deprecated its Solr backend) — they are **kept OFF the dashboard**. Two legitimate
references are registered in `bench/competitors.json`.

| Engine | Lang | License | Adapter kind | Role |
|---|---|---|---|---|
| **Apache Jena Fuseki + `jena-text` (Lucene SAIL)** | JVM | Apache-2.0 | `http-sparql` | The only like-for-like FTS-over-SPARQL: `text:query` ≈ `text:matches`. Surface peer (dashboard). Gather-only docker. |
| **Lucene (embedded) via Anserini** | JVM | Apache-2.0 | `python-lib` (its OWN IR harness) | Kernel BM25 reference on BEIR. **Labelled "sub-component, not an RDF benchmark"** — off the dashboard. |

Scope the kernel comparison to what `sparq-text` implements (token AND/OR, prefix, phrase,
proximity/slop, BM25 k1=1.2/b=0.75) or it is unfair. A real
`scripts/gather-competitors.sh --run --only <id>` writes git-ignored
`bench/competitor-results/`; docker-based competitors are inherently gather-only on a Docker
EC2 box (no Docker on the dev box), so they add zero recurring CI cost.

The **same-box jena-text comparison harness** is `scripts/bench/fts-same-box.sh`
([FABLE-5] sq-hmd7l.2, the `shacl-same-box.sh` template): it provisions a local Fuseki +
jena-text (mem Lucene) over the SAME synthetic corpus, runs the **pinned** `text:query`
translations in [`queries-jena-text/`](./queries-jena-text/README.md) (AND/OR/prefix/phrase
totals only, with no equivalent for `near_slop2`), cross-checks per-workload
hit counts engine-vs-engine BEFORE any timing is trusted (`count_crosscheck` — mismatches
recorded, never adjusted), and emits a canonical-competitor-results envelope
(`canonical:false` off a quiet box). Gap record: `research/gap-fts-2026-07.md`.

## BEIR IR-quality axis (gather-only, sq-1fz0)

The second design axis — **Recall@100 / nDCG@10** on a small BEIR cut (SciFact / TREC-COVID
+ qrels), emitted as **deficits** (`recall_deficit_milli = round((1 - metric) * 1000)`, the
smaller-is-better G4 shape) — is wired as a **download/gather step**, not a committed gate
(the BEIR corpus is not redistributable in-repo). It runs on a gather box via the
`python-lib` adapter kind:

```sh
pip install pyserini beir                              # heavy IR deps (gather box only)
# the kernel BM25 ORACLE (lucene-anserini) on a BEIR cut + qrels:
BEIR_CUT=scifact scripts/gather-competitors.sh --run --only lucene-anserini
# ALSO score sparq-text on the SAME cut+qrels (apples-to-apples), via the shared scorer:
cargo build -p sparq-text --release --example beir_text
BEIR_CUT=scifact SPARQ_TEXT_BEIR=target/release/examples/beir_text \
  scripts/gather-competitors.sh --run --only lucene-anserini
```

Both engines are scored by **one** scorer (`scripts/bench-adapters/beir_ir_adapter.py`)
against the **same** qrels:

- `lucene-anserini` (the kernel BM25 reference, `dashboard_engine_id: null` = **off** the
  dashboard — it has no RDF/SPARQL surface) BM25-retrieves with Anserini (k1=1.2/b=0.75,
  matching sparq-text) → its run is the IR-quality **oracle**.
- `sparq-text` loads the SAME cut as RDF literals (`crates/sparq-text/examples/beir_text.rs`)
  and retrieves with `TextIndex::search` → a TREC run scored by the same
  `--score` path. Comparing sparq-text's deficits to the oracle's tells you the
  IR-quality gap.

The pure scoring half (TREC qrels/run parsers, `recall_at_k`, `ndcg_at_k`, deficit, and the
sparq-input converters) is **fixture-unit-tested in CI** without pyserini/beir installed
(`scripts/bench-adapters/test_adapters.py`, fixtures `beir_qrels.txt` / `beir_run.txt`). Each
gather run writes a git-ignored `bench/competitor-results/<engine>-beir-ir-<cut>-<ts>.json`
(deficits + env/version); a maintainer reviews it before any dashboard snapshot — numbers
never land in git automatically (AGENTS.md: no hard-coded perf). These deficits are NOT a
committed per-PR ratchet in `bench/perf-baseline.json` because the corpus is not present in
CI to derive an honest floor.
