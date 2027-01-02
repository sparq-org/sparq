<!-- [FABLE-5] sq-hmd7l.12 — per-axis gap record: comparative SPARQL federation.
First-read only; work-box WALL-TIME readings are NON-canonical by construction and are
never transcribed here. Per-member HTTP request counts ARE transcribed: they are
deterministic engine-behaviour facts (identical on every box for a fixed corpus seed),
not timings. -->

# Gap record — SPARQL federation (2026-07)

**Axis:** federation (epic `sq-hmd7l`, bead `sq-hmd7l.12`).
**Status:** harness DELIVERED + smoke green (sparq + gather-time Comunica, both in the
explicit and the virtual regime since 2026-12); Jena naive column implemented but
NOT-MEASURED (needs a Jena install: `FED_JENA_ARQ`); no canonical run yet (§4).
**Harness:** `bench/federation/` (`run.sh` + `compare.py` + `comunica_runner.mjs`),
registered as `federation-fedshop`.
**Feeds:** the master table in `research/perf-dominance-gap-2026-07.md` once a canonical
run exists.

## 1. Engines and honest scope

| Engine | Federation surface | Comparability |
|---|---|---|
| sparq | sparq-server `--features service`: SPARQL 1.1 SERVICE eval + on-by-default bound-join pushdown | subject (server regime: HTTP round-trip timed) |
| sparq-fedclient (example `federate`) | virtual `sources=[members]`: source selection, pushdown, bind joins | subject of the virtual regime (library regime, like Comunica) |
| Comunica (`@comunica/query-sparql@^5`) | explicit SERVICE **and** virtual `sources=[members]` (engine-side source selection) | reference federated-SPARQL engine (library regime: engine-internal exec timed; both regimes recorded in the results JSON) |
| Jena `arq` | explicit SERVICE over an empty default graph | naive baseline (JVM startup included, flagged) |

Scope caveats:

- **Correctness before stopwatch (INVARIANT):** per query the canonical result-set
  MULTISETS (not counts) must agree across every engine that executed, BEFORE any
  timing; an executed-but-disagreeing pair is a hard red. The oracle is hermetically
  regression-tested (`compare.py --self-test`: order-insensitive, multiset-sensitive,
  datatype-sensitive, RDF 1.1 plain≡xsd:string, bnode-label-independent).
- **Corpus is FedShop-SHAPED, not upstream FedShop:** a deterministic in-repo
  vendor+ratingsite shop federation (shared product IRIs = join keys). Upstream
  FedShop's dockerized members are replaced by same-box sparq-server replicas —
  variance-controlled, and the only honest option (LargeRDFBench's public endpoints
  are dead). Per-member corpus sha256 + resolved Comunica version are recorded in
  every results JSON.
- **Request counts are uniform:** every engine is pointed at a counting reverse proxy
  per member; ground-truth member relevance is MEASURED (block probes against the
  members' real ports), never assumed.
- **A virtual run starts from nothing:** each run is a fresh process, and its counts
  include the requests that select the sources. A long-lived client that keeps the
  members' descriptions sends fewer.
- **SolidBench** (many small pod-shaped sources) is a follow-up suite candidate.

## 2. First-read findings (work box — request counts transcribed as deterministic facts; wall times NOT)

Full panel, 500-product corpus, seed 42 (5 queries, all oracles AGREED sparq↔Comunica).
Read again in 2026-12 with Comunica 5.6.2; the first reading used 4.5.0.

1. **Fewest requests on every query (deterministic).** Member requests, vendor +
   ratingsite. The virtual columns include source selection:

   | Query | sparq explicit | Comunica 5 explicit | Comunica 4 explicit | sparq virtual | Comunica 5 virtual | Comunica 4 virtual |
   |---|---|---|---|---|---|---|
   | q01 offers ⋈ reviews | 1 + 5 | 2 + 11 | 2 + 248 | 3 + 7 | 6 + 15 | 9 + 40 |
   | q02 one product | 1 + 1 | 2 + 2 | 2 + 2 | 3 + 3 | 6 + 6 | 9 + 9 |
   | q03 offers without a review | 1 + 4 | 2 + 9 | 2 + 2 | 3 + 3 | 5 + 12 | 8 + 6 |
   | q04 vendor only | 1 + 0 | 2 + 0 | 2 + 0 | 3 + 2 | 5 + 4 | 10 + 4 |
   | q05 reviews of one vendor | 1 + 6 | 2 + 14 | 2 + 318 | 3 + 9 | 6 + 18 | 44 + 9 |

   Comunica 4 sent one request per binding in the explicit regime. Version 5 sends
   blocks, so most of the earlier gap is gone: on the join-heavy queries sparq now sends
   about half as many requests, not a hundredth. On q03 Comunica 4 sent fewer requests
   than sparq in the explicit regime, because it read all reviews in one request.
2. **Wall-time ordering (ordinal only, NON-canonical):** sparq's HTTP round-trip was
   consistently 1–2 orders of magnitude below Comunica's engine-internal exec on every
   query — directionally consistent with the request-count gap, but the two timing
   regimes differ (server vs library) and the box is shared: a canonical quiet-box run
   must confirm before any dominance claim enters the master table.
3. **Source-selection signal is real in the virtual regime:** Comunica-virtual contacts
   both members on the single-member query (q04: precision 0.50 — 4 requests to the
   irrelevant ratingsite member) where the explicit regime is precision 1.0 by query
   text. sparq-fedclient has the same precision, for another reason: it reads the
   service description and the statistics of both members (2 requests each) and then
   sends its only query to the vendor. Without statistics (`FED_DESCRIPTORS=0`) it probes
   each pattern instead, with 15 to 18 requests in all, and sends the same queries.
4. **OPTIONAL-SERVICE anti-join agrees cross-engine (q03):** `OPTIONAL { SERVICE … } +
   FILTER(!bound)` produces identical multisets on sparq and Comunica — a semantics
   corner worth locking in as a conformance fact independent of timing.
5. **The major version of Comunica matters** (finding 1). The harness installs `@^5` by
   default, which needs Node ≥ 22, and records the resolved version.

## 3. Gap verdict (per the dominance mandate)

- **Requests/join-strategy: AHEAD (deterministic)**, by a factor of about two against
  Comunica 5. No fix needed.
- **Wall time: LIKELY-AHEAD, NOT-CANONICAL.** Instrument bead = run the panel on the
  canonical quiet box (§4); no P1 fix bead — no dimension read behind.
- **Virtual-regime source selection: AHEAD in requests (deterministic)**, with equal
  precision and recall.

## 4. What a canonical run needs

Quiet dedicated box; `bash bench/federation/run.sh` with `FED_COMUNICA_SPEC` pinned to
an exact version; optionally `FED_JENA_ARQ` for the naive baseline; archive the results
JSON (corpus sha256s + versions are embedded) under the canonical results store, then
promote the verdicts into `research/perf-dominance-gap-2026-07.md`.
