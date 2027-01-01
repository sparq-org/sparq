# sparq-engine

<p>
  <a href="https://crates.io/crates/sparq-engine"><img src="https://img.shields.io/crates/v/sparq-engine.svg" alt="crates.io"></a>
  <a href="https://docs.rs/sparq-engine"><img src="https://docs.rs/sparq-engine/badge.svg" alt="docs.rs"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

The [SPARQL 1.1](https://www.w3.org/TR/sparql11-query/) / [1.2](https://www.w3.org/TR/sparql12-query/) engine over [`sparq-core`](../sparq-core) `Graph`s.

Query in-memory or out-of-core graphs, inspect plans with `EXPLAIN` / `EXPLAIN ANALYZE`, and register custom functions. [Exact temporal comparison and optional year budgets](../../skills/zk-query-proofs/references/exact-temporals.md) preserve fractional precision.

<!-- The detached proof guest does not add an engine dependency. -->
The opt-in [proved evaluator](../../zk/sparql-evaluator/README.md) restricts `target_os = "zkvm"`, rejecting ambient NOW/RAND/UUID in that target only. The experiment is not externally audited.

Prepared query, construct and describe APIs have `_with_budget_detailed` variants preserving typed budget/domain causes. Existing String APIs remain compatible. A repeatable query whose fast plan exceeds a row or byte cap retries once with the ordinary plan. Queries with SERVICE or registered callbacks use the ordinary plan from the start. The test helper `with_ordinary_plans` forces it for capped queries on the calling thread. `QueryBudget.ebv_semantics` selects [version-pinned EBV rules](../../skills/sparql-query/ebv-dialects.md), with REC 2013 as the unannounced default. This does not claim full SPARQL 1.2 support. Rule evaluators can use `query_bgp_with_pattern_source` to join a triple block with one occurrence sourced from an alternate index in the graph's dictionary IDs. The input pattern runs without a BASE, even inside another query. The join shares one query budget and keeps all variables on an empty result. `is_builtin_cast(iri)` identifies unary XSD constructors that take precedence over registered extensions. [Programmatic query guide](../../skills/sparql-query/SKILL.md).

## 🚀 Quickstart

```rust
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use sparq_core::Graph;
let g = Graph::load_str(
    r#"<http://example.org/alice> a <http://schema.org/Person> ."#, "turtle")?;
let rows = sparq_engine::query(&g, "SELECT ?s WHERE { ?s a <http://schema.org/Person> }")?;
let json = sparq_engine::query_json(&g, "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }")?;
# let _ = (rows, json);
# Ok(()) }
```

## ✨ Features

- **SPARQL query** — run [SPARQL 1.1](https://www.w3.org/TR/sparql11-query/) and [1.2](https://www.w3.org/TR/sparql12-query/) over your data (conformance tracked by the CI
  ratchets), plus the *non-standard* `MULTIPLICITY()` aggregate extension — see the SKILL. `GROUP_CONCAT` skips unbound members. An expression error, blank node or triple term leaves the aggregate unbound.
- **[Canonical answers](../../skills/sparql-query/SKILL.md#canonical-answers)** — Set `QueryBudget.canonical_answers` (default `false`) to use UTC for missing timezones in date and dateTime comparisons and deterministic tie rules for ordered SELECT rows and extrema. Compare RDF results with `canonical::term_order`, `canonical::value_order` and `canonical::row_order` independently of a query. Both need the default feature `canonical-answers`.
- **Path multiplicity and correlation** — alternatives/sequences preserve bag counts;
  reachability retains endpoint sets. In `?s ex:p +1` the sign belongs to the literal. Write `?s ex:p+ 1` for one or more steps to `1`. EXISTS and NOT EXISTS carry captures through projection and OPTIONAL, including hidden BOUND reads in ordinary DISTINCT subqueries. [Scoped substitution](../../skills/sparql-query/exists-minus.md) covers nested tests after `UNDEF` and eligible distinct projections before MINUS.
  Nullable paths preserve constant seeds and variable node domains. Path substitution admits positive shapes with locally bound FILTERs. [Boundaries and examples](../../skills/sparql-query/SKILL.md).
- **Correlated anti-joins** with a small set of `sameTerm` keys can use blank node and literal IDs to restrict indexed scans of flat, acyclic basic graph patterns. Row or byte caps preserve the original join plan for these keys. Supported unary XSD casts allow seeding. Conditions with extension callbacks keep these scans unseeded and retain the original `OPTIONAL` when correlations repeat an inner variable. Literal `=` still compares values.
- **Deterministic builtins** — `isNumeric` checks lexical forms and facets independently of arithmetic capacity. EBV and FILTER/BIND comparisons on integers and decimals distinguish nonzero decimals from zero. Promotion to `xsd:float` or `xsd:double` can round a nonzero decimal to zero.
  Invalid numeric/boolean lexicals have false EBV per SPARQL 1.1 §17.2.2. Invalid arithmetic operands error. Arithmetic operators of equal precedence group left to right. At operand start, `+1` preserves its sign in STR and `+ 1` applies unary plus. Integer casts truncate within `i64`. `SUBSTR` clips the original
  one-based interval. Date accessors validate calendars/offsets and normalize next-day midnight; `MIN`/`MAX` retain input terms. Raw numeric/boolean lexical
  forms are checked verbatim; XML whitespace normalization applies to string casts only. [Bounded coverage and numeric limits](../../skills/sparql-query/SKILL.md)
  remain explicit; these corrections do not establish complete builtin conformance.
- **Named graphs** — Read-query `FROM` standardizes source blank nodes apart. `GRAPH` preserves identity, including across nested patterns. `view_empties_default_graph()` reports whether the current scope applies a view's empty default graph.
  Nested `GRAPH` preserves the catalog, empty graphs, bindings and `FROM NAMED` restrictions. `DESCRIBE` traverses the active default graph. Repeated `BNODE(str)` calls with the same string share a blank node within a solution, including inside `GRAPH`.
  For updates with `BNODE()` or `BNODE(str)`, `update_graph_scope` returns `None`. Use a full fork so labels stay fresh across the store even with `USING` or a read view.
- **Deterministic blank nodes** *(opt-in `deterministic-blank-nodes`)* — entropy-free parser/template labels, fresh per solution and disjoint from active input; see the SKILL.
- **RDF 1.2 triple terms** — match [triple terms](https://www.w3.org/TR/rdf12-concepts/), including variables inside them.
- **Materialized full paths** *(opt-in `paths` feature, OFF by default)* — `enumerate_paths` returns intermediate nodes and edges for tied shortest paths, bounded simple paths, or cycles back to their start. Each endpoint is unrestricted, one fixed node, or a graph pattern selecting a candidate set.
- **Query plan introspection** — `EXPLAIN` and `EXPLAIN ANALYZE`.
- **Custom functions** — register Rust closures under function IRIs; see [`docs/extension-functions.md`](../../docs/extension-functions.md).
- **Custom aggregates + window functions** *(opt-in `window-functions`, OFF by default)* —
  `CustomAggregateRegistry`, `window::apply_window` and `query_over` add named aggregates,
  ranking/offset/aggregate windows and frames. By default, window `ORDER BY` compares valid numeric
  keys by value to determine peers. For **non-standard** inline `OVER`/`WINDOW` syntax,
  use `query_over` or `query_over_with_budget` ([query guide](../../skills/sparql-query/SKILL.md)).
- **Parameterized prepared queries** *(opt-in `params`, OFF by default)* —
  `PreparedQuery::bind(name, oxrdf::Term)` / `PreparedUpdate::bind` substitute typed
  values into algebra and reject unknown placeholders, binder outputs and invalid
  term positions. `PreparedQuery::parse_with_transform` runs after binding and before
  optimization. Capacity checks use the transformed, unoptimized algebra. [Query guide](../../skills/sparql-query/SKILL.md).
- **Programmatic algebra** — `PreparedQuery::from_query_with_versions(query, versions)?.optimize()` applies the same optional pass as `parse`, retaining the supplied algebra for numeric and temporal capacity limits.
- **Query-result cache** *(opt-in `result-cache`, OFF by default)* — bounded LRU `cache::ResultCache` keys SELECT/ASK by query algebra, caller graph version and resolved EBV semantics. The caller must advance its `u64` version on every mutation; `is_cacheable` rejects volatile functions,
  SERVICE and custom functions/aggregates. [Cache contract](../../skills/sparql-query/SKILL.md).
- **MVCC / ACID transaction isolation** *(opt-in `txn` feature, OFF by default)* —
  a `txn::TransactionManager` over one logical `Graph`: **snapshot-isolation** reads (`begin_read` → a
  cheap point-in-time `GraphSnapshot`, immune to later commits) and serialized **write** transactions
  (`begin_write` → a private COW fork) with **first-committer-wins** OCC conflict detection (`commit`
  publishes a new generation advancing a `u64` version, or returns `CommitError::Conflict`; a stale
  *non*-conflicting writer is replayed, no lost update). Single-writer SI = serializability (see
  `research/concurrent-serving-litreview-A-mvcc-benchmarks.md` §A.1); built on the existing COW
  delta-overlay substrate. Off, zero code compiles, the default build is byte-identical, no new deps.
- **DP join-order planner (DPccp)** *(opt-in `dp-planner` feature, OFF by default)* — chooses a bushy tree for eligible connected BGPs. Plain SELECT projections with one key per join can use ordered scans, index bind joins, optional `semijoin-bitmap` prefilters and merge or hash joins, even with a deadline or cancellation flag. Interruptible leaf pairs can merge compatible raw ranges directly, even when the planner estimates that probing beats a full scan. In parallel builds, a selective non-star BGP on raw indexes can try a bounded chain of index lookups and fall back to the original `Cout` tree if the chain grows too large. A selective result at the root can also skip or probe a final leaf without changing join order. Interruptible stars can price leaf access when a pattern binds only the shared key and at most one arm can yield multiple matches per key. On native parallel builds a wide subject star can also try bounded probes from a small, exact key set to avoid a large scan, keeping the original tree for fallback. Evaluation-capacity limits keep generic natural joins and their original `Cout` estimates. A row or byte cap allows indexed joins when the query can retry with the ordinary plan. `without_dp_planner` selects greedy GOO for a thread-local scope and `with_dp_planner_budget` sets the enumeration budget. See the [query guide](../../skills/sparql-query/SKILL.md).
- **RDF writer matrix** *(`serialize-rdf` feature — OFF for a library embedder, but the `sparq-cli`/`sparq-server`
  BINARIES enable it via their default-on `jsonld` feature, sq-oy1f.4)* — write a `Graph` (or
  `&[oxrdf::Triple]`) back out as Turtle / TriG / N-Quads / JSON-LD 1.1
  (`serialize::{graph_to_turtle, graph_to_trig, graph_to_nquads, graph_to_jsonld, …}`; the `*_with`
  variants + `prefixes_from_pairs` accept a caller's prefix policy), plus deterministic **pretty**
  (indented, sorted, round-trip-correct) variants and true **W3C JSON-LD 1.1 Compaction**
  (`graph_to_jsonld_compact`) and **Framing** (`graph_to_jsonld_framed`) — thin adapters over the
  dependency-free native pipeline in [`sparq-jsonld`](../sparq-jsonld), **pyld-faithful** (each expected shape in the `sparq-engine-serialize` compaction/framing regression tests is the pyld reference processor's own output for the same RDF).
  The N-Triples writer (`triples_to_ntriples`) is always on; off, zero serializer code compiles, **no
  new dependencies**. The opt-in `streaming-serialization` feature (implies `serialize-rdf`) adds
  `write_turtle_streaming`/`write_trig_streaming` (+ `graph_to_*_streaming`) — render Turtle/TriG into a
  `std::io::Write` one subject-block at a time, **byte-identical** to the buffered writer (used by `sparq-cli dump` under its `streaming-serialization` feature). See [`skills/data-formats/SKILL.md`](../../skills/data-formats/SKILL.md) recipe 6.
- **Oxigraph-shaped per-solution accessor** *(opt-in `query-solution` feature, OFF by default)* —
  `QueryResult::solutions()` yields borrowed, zero-copy `QuerySolution` views (one per row) matching
  Oxigraph's `QuerySolution` API — `get` by name / `VariableRef` / position, `iter` over the bound
  `(Variable, Term)` pairs, panicking `Index` — over the engine's columnar `{vars, rows}` table with
  no second materialisation (eases Rust Oxigraph interop / migration). Off, zero code compiles, no
  new deps. See [`skills/sparql-query/SKILL.md`](../../skills/sparql-query/SKILL.md).
- **Read trace** *(opt-in `read-trace` feature, OFF by default)* — `with_read_trace` reports which graphs the queries in a closure read. See the [query guide](../../skills/sparql-query/SKILL.md).
- **Structured EXPLAIN** *(opt-in `explain-json` feature, OFF by default)* — `explain_plan` /
  `explain_plan_analyze` → a typed `PlanNode` tree (BGP `estimated`, `actual`/`nanos`, per-operator **q-error**) + `to_json()` + a bounded `SlowQueryRing`; off, build byte-identical.
- **Semi-join reducers + membership-cluster planning** *(opt-in `semijoin-bitmap` / `yannakakis` / `cluster-materialize` features, OFF by default)* — `semijoin-bitmap`
  prefilters binary-join scans with an exact membership bitmap; `yannakakis` adds a bottom-up full-semijoin prepass
  for acyclic BGPs (cost-gated; cyclic keep LFTJ); `cluster-materialize` (SP2Bench q07) evaluates an unbound-predicate container-membership pattern together with its small bound-predicate anchor STANDALONE and natural-joins it to the rest, instead of bind-joining the wide relation per driver binding. Pure join-order; result-identical to off (proven differentially); off, no new deps.
- **Algebra rewrite pass** *(opt-in `algebra-rewrite` feature, OFF by default in this library; the shipped `sparq-cli`/`sparq-server` binaries and the conformance/differential harnesses light it by default — sq-7d3dj.30.13)* — `PreparedQuery::parse` folds a `FILTER(?v = <iri>)` IRI constant into the group's triple patterns (an indexed constant-seeded scan, not a post-join filter) and rewrites `OPTIONAL … FILTER(!bound(?v))` to an anti-join (`Minus`); IRI-only (never a literal — the `sq-lr2ii` avoidance contract), bag-result-equivalent, off byte-identical, no new deps. For caller-supplied algebra, a subject join uses the filtered predicate cardinality to choose between grouped lookups and intersecting subject-ordered ranges. An `OPTIONAL` plus `!bound` negation whose condition has no correlation to seed from (SP2Bench q07's nested levels) evaluates its left side once. The `antijoin-static-decline` feature that used to gate this is kept for existing manifests and has no effect.
- **Dates, times and durations** *(opt-in `sep-0002` feature; on in `sparq-cli`, `sparq-server` and the Python package)* — `+`, `-`, `*` and `/`, `YEAR` to `TZ`, `ADJUST` and casts, as SEP-0002 of the SPARQL community group and XPath define them.
- **Equality-FILTER value join** *(opt-in `value-join` feature, OFF in this library's default; sparq-server enables it)* — the engine joins disconnected pattern components on `FILTER(?a = ?b)` using SPARQL value keys. In groups of one or two patterns, a mandatory residual equality such as `FILTER(?v = "Alice")` can also seed index scans with candidate object IDs. Larger groups and groups with a pushed scan predicate retain their join order. Only a filter local to a component can seed its scans. The original FILTER rechecks matches and projection preserves each stored term. EXPLAIN shows direct probes and labels the fallback plan when candidate discovery requires execution. Fixed GRAPH targets use their own dictionaries. Variable GRAPH targets defer scan estimates and IDs to execution. ANALYZE records probes even when they find no rows. It omits probes skipped during pattern preparation. Date and dateTime keys retain exact fractional seconds and timezone presence. ASK and LIMIT can stop the join early. Each component and the cumulative candidate pairs of each join must fit the row and byte budgets, including rejected pairs. EXPLAIN describes the effective cap and any leading blocks. ANALYZE marks counts that reach the cap and omits their q-error. ASK can probe two anchored paths for a shared endpoint and verify the equality before materialising the components. With `dp-planner`, a filtered UNION seeded by one subject can also answer ASK from a complete match in a short arm. Inconclusive probes resume the original evaluation.
- **Scalar expression programs** (opt-in `scalar-program`, off by default) compile eligible FILTER and BIND expressions once per operator. See the [query guide](../../skills/sparql-query/SKILL.md) for fallback conditions.
- **Vector-at-a-time columnar dispatch** *(opt-in `vectorized` feature, OFF by default)* — FILTER and aggregate operators use a columnar path for ≥ 256-row batches; the hybrid tri-mask delegates tie/unknown lanes to the scalar path (byte-identical). I5 probe counters (`reset_stats`/`stats_snapshot`/`VecStats`) are test-facing only. Off, zero code compiles, no new deps.
  `DataChunk::select_numeric` resolves integer and decimal ties using the original IDs. Integral thresholds are exact. For fractional thresholds it uses the shortest decimal spelling (such as `0.1`) unless `sparq_core::decimal_needs_exact_comparison` flags it, in which case it uses the exact value of the `f64`. `decode_numeric_column` includes valid uncached decimals and `select_decoded` compares only the rounded images.
- **Id-level term-identity FILTER fast path** *(opt-in `id-filter-fastpath` feature, OFF by default)* — Compiled `=` and `!=` filters can compare IRIs and blank nodes by dictionary ID. The engine checks constant predicates against the live snapshot and uses value comparison for literals and triple terms. Query-local IRIs can still compare differently. See the [query guide](../../skills/sparql-query/SKILL.md).
- **String top-k** — Native builds can keep the best borrowed keys for a bounded ORDER BY on a single plain string variable. Input positions preserve ties under the default rules. Canonical answers use the full sort. For large single-predicate scans, native parallel builds can skip blocks whose lexical bounds prove every object falls outside the current heap. Mixed columns use general selection. The general sort path can also use borrowed plain `xsd:string` keys with the opt-in `topk-lazy-strkey` feature (off by default).
- **Audited cancellation pointer boundary** — the executor keeps its thread-local/rayon budget snapshot `Copy` with a non-owning cancellation pointer; a lifetime-bound guard keeps the caller's `Arc<AtomicBool>` alive through scoped worker joins, restores the previous budget scope on return or unwind, and clears the pointer when the outermost scope exits. The four `unsafe` sites are listed in the workspace unsafe register.
- **SELECT-JSON streaming and cancellation** — `query_json_stream_with_budget` can send solutions during a scan or, with the default feature `stream-joins`, a large final hash, merge or index probe join. The native engine uses the chosen plan's probe order and can apply row filters, projection, DISTINCT and slicing across blocks and UNION branches. Returning `ControlFlow::Break` stops the work. An expired budget refuses before evaluation. A later failure leaves any partially delivered document unclosed.
- **VERSION-aware parsing with your own parser** — `parse_versioned_query(parser, text)` / `parse_versioned_update(parser, text)` parse the unchanged text with the caller's configured `spargebra::SparqlParser` (base IRI, prefixes, custom aggregates; it stays the syntax authority) and return the algebra plus the leading prologue's `VERSION` labels in source order. Pass query labels to `PreparedQuery::from_query_with_versions`; `parse_update_rec2013` applies UPDATE's REC 2013 restriction. Only the initial prologue accepts `VERSION`. An update can add or replace `PREFIX` and `BASE` after each operation's `;`. In update expressions, `IRI()` and `URI()` resolve relative strings against the base in scope for that operation. Labels are not validated at parse time. `VersionedParseError::is_syntax` keeps the parser's diagnostic text unchanged; `is_prologue` marks a declaration that could not be accounted for, which is refused rather than guessed. The API used is that of crates.io `spargebra` 0.4.6 (later prologues need the workspace's fork), including under its `standard-unicode-escaping` feature. See the [EBV dialect contract](../../skills/sparql-query/ebv-dialects.md).

## 📚 Learn more

- **How-to** — [query guide](../../skills/sparql-query/SKILL.md); **API** — [docs.rs](https://docs.rs/sparq-engine). Prepared-query rewrites use `with_query` to retain VERSION metadata. UPDATE and the PATHS extension are REC 2013 only and reject unsupported announcements; see the [EBV dialect contract](../../skills/sparql-query/ebv-dialects.md).
- **Design** — [`research/ARCHITECTURE.md`](../../research/ARCHITECTURE.md) and the planning / parallelism verdicts in [`research/`](../../research).
- **Performance** — numbers live on the [benchmarks dashboard](https://sparq.jeswr.org/dev/bench), not in docs.
- **Contribute** — [`AGENTS.md`](../../AGENTS.md) and [`CONTRIBUTING.md`](../../CONTRIBUTING.md).

## License

[MIT](../../LICENSE).
