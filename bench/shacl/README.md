<!-- [OPUS-4.8] sq-7iai — SHACL validation benchmark suite. Design: research/capability-benchmark-program.md §3.1. -->
# SHACL validation suite

The SHACL analogue of the LUBM template: an **overview** dashboard row, a **self-asserting
deterministic gate** (regression alerts), and a **competitor** comparison surface. It is the
cleanest competitor surface — Jena-SHACL / pySHACL / rdf-validate-shacl all run the *identical*
`(data graph, shape graph)` pair and emit a `sh:ValidationReport`, so `#violations`/`conforms`
cross-check before any timing is trusted.

## Data substrate

The suite reuses the **LUBM(1) ABox** (`bench/lubm/gen.sh 1 0`, ~103k N-Triples, the
commit-pinned UBA generator) as its SHACL **data graph** — exactly what Trav-SHACL / Re-SHACL do.
`bench/shacl/gen.sh` is a thin wrapper over the LUBM generator: it emits two paths on stdout, the
data N-Triples and the committed `shapes/` directory. The workloads validate the **raw ABox** (no
entailment), so their violation counts are deterministic constants at the pinned corpus.

`run.sh` fixes `univ=1` (~103k triples) and seed 0 for `expected.tsv`. The same-box
comparison defaults to `univ=1` and `univ=10`. Override with `SHACL_UNIVS`.

## Workloads — the 5 committed shape graphs (`shapes/*.ttl`)

| Workload | Constraints exercised | Targets |
|---|---|---|
| `cardinality` | `sh:minCount` / `sh:maxCount` (focus-node enumeration + path counting) | `ub:FullProfessor` |
| `datatype_range` | `sh:datatype` + `sh:pattern` (XSD lexical space) | `ub:GraduateStudent` |
| `class_nodekind` | `sh:class` (subclass-closure target) + `sh:nodeKind` (target selection at scale) | `ub:FullProfessor` |
| `node_paths` | `sh:node` on the advisor + the `memberOf` / `subOrganizationOf` sequence path | `ub:GraduateStudent` |
| `sparql_constraint` | `sh:sparql` (SHACL §5.2) routed through `sparq-engine` — the path unique to sparq's architecture (kept separate, **not** the headline) | `ub:GraduateStudent` |

Each shape is authored so a **fixed fraction of focus nodes is invalid** at the pinned corpus, making
the violation count a deterministic constant. The constants in `expected.tsv` were **derived by
running `sparq-shacl`** on the corpus (not guessed) and each is **independently cross-checked against
the raw ABox** (see the `expected.tsv` header).

## Deterministic gate (HARD) vs timing (ADVISORY)

`run.sh` is the self-asserting entry point (the LUBM pattern). It validates with the
`crates/sparq-shacl/examples/bench_shacl.rs` runner and **asserts, per workload, vs `expected.tsv`,
exit 1 on any drift**:

- **`<workload>_violations`** — `report.results.len()` (the primary gate).
- **`<workload>_conforms`** — `report.conforms` as 0/1 (a correctness drift detector).
- **`<workload>_focus_nodes`** — the distinct focus nodes the targets select (a target-selection
  regression detector; engine-independent — pure target selection via `sparq_shacl::count_focus_nodes`).

Plus the **`shacl_w3c_pass` ratchet** — the W3C `data-shapes` core pass count (only tightens) — which
lives in `crates/sparq-shacl/tests/w3c_core.rs` (`BASELINE_PASS`, asserted by `cargo test`), not on the
benchmark dashboard.

`scripts/ci-bench.sh` collects `shacl_<workload>_validate_us` when `javac` and `rapper` are
available. On main, `scripts/bench_hardzone.py` checks timings against history. They have no
fixed floor in `scripts/perf-gate.py`. The example also reports load time locally.

## Running it

```sh
cargo build --release -p sparq-shacl --example bench_shacl
bench/shacl/run.sh                       # self-asserting: exit 1 on any count drift
```

`run.sh` uses `ITERS=3` by default. Set `BENCH_SHACL` to use a different binary.
`bench_shacl` emits, per `shapes/*.ttl`, a 6-column TSV
`name<TAB>violations<TAB>validate_us<TAB>conforms<TAB>focus_nodes<TAB>load_us`. `run.sh` asserts the
deterministic columns and forwards the `name<TAB>violations<TAB>validate_us` 3-column contract the
ci-bench hook consumes. The example runs independently of the CLI's optional `shacl` feature.

## Competitors

All run the identical `(data, shapes)` pair and emit a `sh:ValidationReport`:

| Engine | Lang | License | Adapter kind | Role |
|---|---|---|---|---|
| **Apache Jena SHACL** (`shacl validate`) | JVM | Apache-2.0 | `report-cli` | Tier-1 correctness oracle + mainstream baseline |
| **pySHACL** | Python | Apache-2.0 | `report-cli` | Tier-1 W3C reference impl; the correct-but-slow anchor |
| **Zazuko rdf-validate-shacl** | JS | MIT | `js-lib` | WASM-peer for sparq's browser SHACL story |

Registered in `bench/competitors.json` (with the `engines`/`values` dashboard seam **empty** in git
per AGENTS.md — no hard-coded perf). For `scripts/gather-competitors.sh --run --only <id>`, set
`SHACL_DATA` to the data file and `SHACL_SHAPES` to a shapes file or directory. Results go to
`bench/competitor-results/`. Jena can run locally or via Docker. The shared adapters live in `scripts/bench-adapters/` (`report_cli_adapter.py` +
`shacl_report_count.py`; `js_shacl_adapter.mjs`).

**Honest caveat:** `sparq-shacl` does **not** deduplicate results across traversal routes (matching
the W3C suite's per-occurrence expectations). Engines that *do* dedup will report a different
`#violations` for the same data, so check the traversal routes before comparing counts.
`scripts/bench-adapters/cross_check_shacl.sh` uses a separate Turtle fixture. It requires
identical counts and conformance flags from the engines that ran. Fewer than two gives a
notice and exit 0.

**Same-box comparison harness** (`sq-7d3dj.33`): `scripts/bench/shacl-same-box.sh` runs sparq vs
pySHACL vs Jena SHACL **in-process, validate-only, best-of-N** over these workloads *plus* the
SPARQL-constraint-heavy `shapes-sparql/sparql_heavy.ttl` set (kept out of `shapes/` so this
suite's `expected.tsv` gate is untouched), records count agreement per workload without enforcing it, and writes
envelopes to `OUT_DIR` (default `/tmp/shacl-same-box-results`).
First read + the `sh:sparql` root-cause: `research/shacl-baseline-2026-07.md`.
`<focus_nodes>` is engine-independent. `sh:sparql` coverage differs across engines — scope perf to
constraints all Tier-1 implement.
