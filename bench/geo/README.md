<!-- [OPUS-4.8] sq-tf8n — GeoSPARQL benchmark suite. Design: research/capability-benchmark-program.md §3.5. -->
# GeoSPARQL suite

The GeoSPARQL analogue of the LUBM/SHACL template: an **overview** dashboard row, a
**self-asserting deterministic gate** (regression alerts), and a **competitor** comparison
surface. The gate is **COUNTS-NOT-COORDINATES**: floating-point geometry is not bit-stable, so it
asserts only result-set **sizes** and the OGC compliance **pass count** — never a coordinate value.

## Data substrate

A **FIXED CRS84 point corpus**: 100 000 seeded random `POINT(lon lat)` `geo:wktLiteral`s over an
~8°×8° France-ish window (`seed 20260615`, longitude `[-4, 4)`, latitude `[47, 55)`). The corpus is
generated **deterministically** by `bench/geo/gen.sh`, which shells out to the
`crates/sparq-geo/examples/bench_geo.rs` `gen` subcommand — so the committed `expected.tsv` counts
and `bench_geo`'s in-process fallback corpus are **byte-identical** (no f64-formatting drift between
Rust and shell). The corpus is gitignored + regenerable (`/tmp/geo`); there is **no external
download or toolchain** (pure Rust — no `javac`/`rapper`/Docker).

## Workloads

| Workload | What it counts | Engine surface |
|---|---|---|
| `within10km` | #entities within 10 km great-circle of `(0, 51)` | `GeoIndex::within_distance` (`geof:`/within) |
| `within50km` | #entities within 50 km great-circle of `(0, 51)` | `GeoIndex::within_distance` |
| `nearest_k10` | k=10 nearest entities to `(0, 51)` (invariant: count == k) | `GeoIndex::nearest` |
| `nearest_k100` | k=100 nearest entities to `(0, 51)` | `GeoIndex::nearest` |
| `geof_within` | #corpus points satisfying `geof:sfWithin(point, 1°×1° box)` | `geof::lex::sf_within` (the filter-function path) |
| `geo_compliance_pass` | #OGC topology fixtures (sf/eh/rcc8) matching the spec truth value | `geof::lex::{sf,eh,rcc8}*` |

`queries/*.rq` render the within/`geof:` workloads as GeoSPARQL `SELECT (COUNT(?e) …)` queries —
the EXACT-SEMANTICS form an external GeoSPARQL endpoint executes, so the result-set **size**
cross-checks against `sparq-geo` before any timing is trusted. (The `geof_within` planar-degree-space
`sfWithin` count differs from the great-circle `within*` counts — different operation + unit.)

## Deterministic gate (HARD) vs timing (ADVISORY)

`run.sh` is the self-asserting entry point (the LUBM pattern). It runs `bench_geo bench` over the
fixed corpus and **asserts, per workload, vs `expected.tsv`, exit 1 on any drift**:

- **result-set SIZE** of each within / nearest / `geof:` query (the primary gate — counts only,
  derived by running, never coordinate values).
- **`geo_compliance_pass`** — the OGC GeoSPARQL topology fixture pass count, which may only
  **tighten** (a pass count below the pinned value is a coverage regression).

The compliance ratchet is gated cross-commit as the **deficit** `geo_compliance_deficit`
(= `GEO_COMPLIANCE_MAX − passing`, currently `25 − 25 = 0`) — a smaller-is-better integer with
`mode:"auto"` in `bench/perf-baseline.json`, so coverage can only ratchet **down** (gap G4 of the
design: a larger-is-better score expressed as a deficit, zero `perf-gate.py` change). A broader
hand-curated topology ratchet lives in `crates/sparq-geo/tests/ogc_compliance_ratchet.rs`
(`OGC_RATCHET_FLOOR`, asserted by `cargo test`).

`bench_geo join-checks` builds a separate grid of points and diagonal lines.
Each box contains a matching endpoint and a point off the line. The runner
compares every returned subject pair against that construction and counts
calls to the registered `geof:sfIntersects`. The GeoSPARQL step in
`scripts/ci-bench.sh` gates `geo_join_exact_checks` against
[`perf-baseline.json`](../perf-baseline.json) alongside the compliance deficit.
The dashboard timings (`geo_<name>_us`) remain advisory.

## Running it

```sh
cargo build --release -p sparq-geo --example bench_geo
bench/geo/run.sh                         # exit 1 on any count drift
target/release/examples/bench_geo join-checks
```

`bench_geo bench <corpus.nt> [iters]` emits, per workload, the `name<TAB>count<TAB>us` contract the
ci-bench hook consumes; `run.sh` asserts the deterministic `count` columns and forwards the contract.
(`sparq-geo` is the *isolated* geo crate — not a `sparq-cli` dependency — so the runner is a crate
`--example`, not a CLI subcommand.) `bench_geo` with no args runs the human-readable latency report
(the `geo-index-bench` registry entry, numbers for the crate README).

## Competitors

| Engine | Lang | License | Adapter kind | Role |
|---|---|---|---|---|
| **GeoSPARQL-Jena / Fuseki-geosparql** | JVM | Apache-2.0 | `http-sparql` | **Compliance bar** — the only triplestore with full **GML + WKT**; since sparq-geo does both, the right like-for-like for *coverage*. POST the `queries/*.rq` → parse SPARQL-JSON → count. |
| **PostGIS** | C | GPL-2.0 (server) | — (bespoke) | **LOOSE lower bound only** — relational R-tree (`rstar`-style) sub-component, **NOT** a `geof:`/SPARQL-graph-join competitor. Must match CRS/operation semantics (sparq-geo great-circle vs PostGIS geodesic/projected) or omit. |

Registered in `bench/competitors.json` (with the `engines`/`values` dashboard seam **empty** in git
per AGENTS.md — no hard-coded perf). A real `scripts/gather-competitors.sh --run --only geosparql-jena`
writes git-ignored `bench/competitor-results/`. Docker-based competitors are inherently gather-only on
a Docker EC2 box (no Docker on the dev box), so they add zero recurring CI cost.

**Honest caveat:** sparq-geo's `within*` queries use a **great-circle** metric in CRS84 long/lat
degree space; an external endpoint must use the same metric (and `geof:distance` semantics) for the
**count** to agree, and the **count** must agree before any timing is meaningful. PostGIS geodesic vs
projected distance is a different operation — it is a sub-component lower bound, not a SPARQL peer.

## Geographica real-world family (opt-in)

`GEO_GEOGRAPHICA=1` adds a second workload family to `scripts/bench/geo-same-box.sh`: the
**real-world part of Geographica** (Garbis, Kyzirakos, Koubarakis, ISWC 2013).

- **Data**: `geographica.sh` fetches the six upstream files (GeoNames, LinkedGeoData, the Greek
  Administrative Geography, DBpedia, hotspots and CORINE land use) into `/tmp/geographica`, checks
  the **pinned sha256** of each file and of the merged corpus, and **normalises** the `EPSG/4326`
  anchor, whose coordinates are really lon/lat, to plain CRS84. Both engines then read every
  literal the same way (Jena would swap the axes, sparq would see an unknown CRS).
- **Queries**: `queries-geographica/*.rq`, with the upstream name in each header.
  - Changed in all of them: the `GRAPH` wrapper is gone, because both engines load one merged
    graph and each file has its own predicates, and the query **counts** its results. A query
    that computes a geometry or a number counts `COUNT(?ret)` over a `BIND`, so only rows in
    which the function gave a value count.
  - Two queries also have a `.jena.rq` form for Jena 5.4.0: `q15` (`spatialF:nearby`), because
    `geof:distance` with `uom:metre` doesn't run there (`research/gap-geo-2026-07.md` §6d), and
    `q18` (`geof:relate`), because its `geof:sfEquals` never holds between two points.

| Queries | Upstream workload |
|---|---|
| `q01`–`q06` | micro, functions that aren't topological |
| `q07`–`q17` | micro, selections with a given geometry |
| `q18`–`q27` | micro, joins of two layers |
| `q28`, `q29` | micro, aggregations (`geof:aggBoundingBox` and `geof:aggUnion` of GeoSPARQL 1.1) |
| `stat0`–`stat2` | scenario "compute statistics" |
| `rapid0`–`rapid5` | scenario "rapid mapping" |

- **Left out**: three scenarios that a count can't check: map search (the published list has a
  placeholder instead of the name to search), geocoding (it uses no geometry function) and
  reverse geocoding (`LIMIT 1`).
- **Oracle**: `queries-geographica/expected-geographica.tsv`. sparq, Jena and GEOS gave the same
  counts, except that Jena can't answer `q06`, `q28` and `q29`. The header of the file names the
  queries that can need a longer `GG_TIMEOUT_S` for Jena. The comparison
  withholds a sparq timing if the count differs from the pinned one, and a Jena timing if the two
  live counts differ.
- **sparq runner**: `bench_geo query <corpus.nt> <query.rq> [iters]` loads the unchanged corpus
  and builds a `GeoIndex` for the layer predicates before it times the query. It emits
  `name\tcount\tus` with the count from the query. `q28` and `q29` need a runner that was built
  with `--features geof_aggregates`, as `geo-same-box.sh` builds it.
- **Joins**: the engine probes the R-tree for boxes that intersect and checks each candidate pair
  with the filter of the query. The synthetic join gate runs without the Geographica download.

## GeoSPARQL Compliance Benchmark family (opt-in) <!-- [SONNET-4.6] sq-ql2iy -->

The **published cross-engine GeoSPARQL row** — Jovanovik/Homburg/Spasić, *A GeoSPARQL
Compliance Benchmark* (ISPRS IJGI 10(7):487, 2021; arXiv:2102.06139) — is scored by a
specific artifact: 206 SPARQL queries over the 30 GeoSPARQL 1.0 requirements, each with an
expected SPARQL-Results-XML answer. It is a **conformance** family, not a timing one: the
metrics are *correct answers* and a *requirements-weighted compliance %*.
This is a community benchmark, not OGC certification.

```sh
GSB="$(bash crates/sparq-geo/fetch-geosparql-benchmark.sh)" # returns the pinned checkout
cargo run --release -p sparq-geo --features geosparql_rewrite,geof_accessors \
    --example gsb_compliance -- "$GSB/src/main/resources" # TSV, then the two metrics
```

- **Data + queries** — `crates/sparq-geo/fetch-geosparql-benchmark.sh` is the shared recipe for
  the example and the ratchet. It checks out the pinned Git commit by default;
  `GEOSPARQL_BENCHMARK_PIN=HEAD` or another revision overrides it, and
  `GEOSPARQL_BENCHMARK_DIR` selects an existing checkout without modifying it.
  Queries, answers and data are under the returned checkout's `src/main/resources`.
  A clean checkout already at the full pinned commit can be reused offline;
  mutable refs such as `HEAD` refresh from upstream. Locally changed fixtures and
  directories without checkout provenance are refused.
  The external GPL-2.0 corpus is gitignored and never vendored.
- **System under test** — one sparq GeoSPARQL stack driven uniformly across all 206 queries
  (nothing is special-cased per query): RDF/XML load, `sparq-reason` RDFS materialisation,
  the `geof:` registry with `geof_accessors`, and a query entry point. The last two are
  runtime toggles — `GSB_RDFS=0` and `GSB_REWRITE=0` — because **both change the score
  materially**, and a compliance number without its configuration is meaningless. The
  historical 2×2 matrix is in `research/gap-conformance-cross-engine-2026-07.md` §3.7.
  The rewrite now includes asserted triples and resolves feature and geometry-node operands.
- **Scoring** — reproduces the benchmark's own weighting (each requirement `1/30`, split
  over its query groups, a 4-query serialisation group splitting `1/3, 1/3, 1/6, 1/6`) and
  its own comparator, shared with the ratchet: ordered variables and rows; WKT
  space/newline removal, trimming and lowercasing; GML canonicalization without
  comments; and sequential `-alternative-N.srx` answers. XML character-data
  whitespace, numeric lexical forms and geometry serialization differences remain
  significant. Invalid GML is compared verbatim. The scoring table and comparator
  have corpus-free tests under `cargo test -p sparq-geo --all-features`.
- **Triage** — `GSB_DEBUG=<query-id-prefix>` dumps the rewritten query plus actual-vs-expected
  result sets for the matching failures. Every non-passing requirement in the recorded run
  was triaged this way before being written down as a gap.

Comparison-only (opt-in, no CI cost, needs network): the per-commit HARD gate stays `run.sh`
+ `expected.tsv` above, unchanged. The recorded score lives in the research record, not here.
