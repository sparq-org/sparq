---
name: sparql-query
description: Run SPARQL 1.1/1.2 queries (SELECT/ASK/CONSTRUCT/DESCRIBE) and UPDATE against the sparq RDF engine in Rust — load RDF into a sparq_core::Graph, then use sparq_engine::{query, ask, query_json, count, construct, describe, update}; covers property paths, RDF 1.2 triple terms, aggregates/subqueries, custom extension functions (query_with_functions / FunctionRegistry), prepared queries, query budgets/timeouts, named-graph dataset views, and EXPLAIN. Use when an agent or developer needs to embed/execute SPARQL over sparq.
---

# sparq SPARQL query surface

<!-- zkp-10.1: the separate proof guest is not the ordinary query API. -->
For experimental exact-dataset proofs, use the detached
[proved evaluator](../../zk/sparql-evaluator/README.md). Its `zkvm` target disables
ambient clock/entropy functions and its wrapper applies a narrower admission
profile. It does not change ordinary native or WASM query semantics and is not
externally audited.

`sparq-engine` is the SPARQL query/update engine over `sparq-core::Graph` (a dictionary-encoded,
permutation-indexed in-memory RDF store). You load RDF into a `Graph`, then call free functions in
`sparq_engine` to run SELECT/ASK/CONSTRUCT/DESCRIBE and SPARQL Update. Results come back either as a
typed `QueryResult` (rows of `Option<oxrdf::Term>`) or directly as a SPARQL-1.1-JSON string.

Arithmetic groups left to right within each precedence level. For example,
`8 / 2 * 2` evaluates to 8 and `8 / (2 * 2)` evaluates to 2. Multiplication
and division bind more tightly than addition and subtraction.
At the start of an operand, an adjacent sign belongs to the numeric literal.
`STR(+1)` yields `"+1"` and `STR(+ 1)` yields `"1"`. Whitespace and comments
may follow an operator. They cannot split a numeric token, so `1 - - -2`
evaluates to −1 and `1 - - - 2` is a syntax error.

Computed `xsd:decimal` results (arithmetic, SUM/AVG, numeric functions and SECONDS)
drop trailing fractional zeros beyond the first fractional digit: `2.0 * 3.28084`
returns `"6.56168"^^xsd:decimal`, `2.50` becomes `2.5`, and `2.0` stays `2.0`.
Spellings without a fractional part, and cast results, follow the approved W3C
SPARQL results as before: a scale-zero decimal sum can be `"6"^^xsd:decimal`,
`xsd:decimal(0)` yields `"0"^^xsd:decimal`, and `xsd:decimal("0")` yields
`"0.0"^^xsd:decimal`. Data/query literals retain their exact lexical form in
plain SELECT and STR, as do MIN/MAX/SAMPLE when selecting an input term.
Result writers preserve those terms.

With a query BASE, angle-bracket references, subsequent BASE and PREFIX
declarations, `IRI()` and `URI()` resolve relative references using
[the RFC 3986 algorithm](https://www.rfc-editor.org/rfc/rfc3986#section-5.2).
For example, with `BASE <https://h/a/b>`, `<//other/a/../b>`, `IRI("//other/a/../b")` and
`URI("//other/b")` produce `<https://other/b>`. Absolute operands retain
their spelling, including literal dot segments. Resolution preserves percent
escapes, queries and fragments. A path that would start with `//` after
merging without an authority is invalid. Under `BASE <urn:/x>`, `<.//y>`
fails to parse and `IRI(".//y")` or `URI(".//y")` leaves a projected cell
unbound. Explicit `<//y>` and `<urn://y>` both name `<urn://y>`.
UPDATE does the same with the BASE in force at each operation.
For the same behavior in Rust, enable the default-off `sparq-core/iri-resolution`
feature. It re-exports `spargebra::resolve_iri_reference` from the vendored
SPARQL parser (`sparq-spargebra` starting with `0.4.7`).
Call `sparq_core::resolve_iri_reference(&base, reference)` with
an `oxiri::Iri<String>` base and a `&str` reference. Invalid inputs yield `None`.

In EXISTS and NOT EXISTS, bound outer terms constrain subquery inputs before
projection and both OPTIONAL operands before matching. Dependent nested tests
inherit this substitution before MINUS compares solution domains, including
when a local match binds a variable left unbound by the outer row.
An ordinary DISTINCT subquery can test a hidden outer variable with BOUND
even if a different captured variable appears in the projection.
[Correlated EXISTS with MINUS](exists-minus.md) documents how captured bindings
affect solution domains, including those of eligible `SELECT DISTINCT` projections.
A query or an update with `VERSION "1.2"` follows [the rule of SPARQL 1.2](exists-minus.md#sparql-12):
each group inside EXISTS starts with the tested solution.

There, `1 = "a"` is also false and no error, so `FILTER(?x != 1)` keeps strings.
Query options can pin [the rules for EBV, EXISTS and equality](ebv-dialects.md) to REC 2013 or the
SPARQL 1.2 drafts of 12 September and 22 December 2026. VERSION announcements are retained and
explicit contradictions reject evaluation; this is not full 1.2 conformance.
With your own `SparqlParser`, keep them via
`parse_versioned_query`/`parse_versioned_update`.

Read named members through `Graph::named()` (pairs of name and `NamedGraph`, which
derefs to `Graph` and opens a store slot on first access) or indexed `named_graph(&name)`;
`named_graph_index(&name)` returns the first matching Vec position for
`apply_delta_to_named` (re-resolve it after membership changes; it is not a durable slot ID). Direct field access is unavailable. Build in-memory datasets with the fallible named graph
methods documented in [data formats](../data-formats/named-accessors.md).

## Quickstart

`Cargo.toml`:

```toml
[dependencies]
sparq-core = "0.1"
sparq-engine = "0.1"   # default features: parallel, regex, digest, canonical-answers, spatial-join, lateral
oxrdf = { version = "0.3", features = ["rdf-12"] }   # only if you build Terms yourself
```

```rust
use sparq_core::Graph;

let ttl = r#"@prefix ex: <http://ex/> .
    ex:alice ex:knows ex:bob ; ex:age 30 ; ex:name "Alice" .
    ex:bob   ex:knows ex:carol ; ex:age 25 ; ex:name "Bob" ."#;

// Load RDF: "turtle" | "ntriples" | "nquads" | "trig".
let g = Graph::load_str(ttl, "turtle").unwrap();

// SELECT -> typed rows.
let r = sparq_engine::query(
    &g,
    "PREFIX ex: <http://ex/> SELECT ?s ?age WHERE { ?s ex:age ?age . FILTER(?age > 28) }",
).unwrap();
for row in &r.rows {
    // r.vars: Vec<Variable> in column order; each row cell is Option<oxrdf::Term> (None = unbound).
    println!("{:?}", row[0].as_ref().map(|t| t.to_string()));
}

// SELECT straight to a SPARQL 1.1 JSON results string (skips per-cell Term allocation).
let json = sparq_engine::query_json(&g, "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }").unwrap();

// ASK -> bool (early-exits: pattern evaluated under an implicit LIMIT 1).
let yes = sparq_engine::ask(&g, "PREFIX ex: <http://ex/> ASK { ex:alice ex:knows ?x }").unwrap();
```

`Graph::load_str` ignores graph names in TriG/N-Quads (folds into the default graph). To keep named
graphs (so `GRAPH <g> {…}` / `GRAPH ?g {…}` work), use `Graph::load_dataset(text, "nquads"|"trig")`.

`g.has_raw_memory_indexes()` checks whether the default graph uses raw in-memory
indexes and an in-memory dictionary, including after reopening a store with
all these sections loaded into memory. Check `g.store().has_overlay()` separately
when scheduling point lookups against the base alone.
For a uniqueness check, use the counts from `g.store().pred_stat(predicate_id)`
only when `g.store().has_exact_pred_stat(predicate_id)` is true. Otherwise verify the keys
in the scan. Exact counts alone do not rule out an unbound ID.

## Key APIs

The ordinary text-query entry points take `&Graph` + `&str` and return `Result<_, String>` (parse + eval errors are
`String`). The result types:

- `sparq_core::meter::{Ledger, Limits, Dim, Exceeded, TermRef}` provides explicit work
  accounting. `Limits::default()` uses `usize::MAX` as the unbounded sentinel.
  `charge` refuses without debiting; `Bytes` checks and charges aggregate and current
  document bytes together; `open_document` resets only document bytes. `term` and
  `stored_term` size lexical components plus `TERM_NODE_BYTES` per RDF node, refuse
  terms over the per-term `term_bytes` cap without debiting `TermBytes`, and walk
  triple terms iteratively up to `MAX_TRIPLE_DEPTH`. A nesting refusal reports
  `Dim::TermDepth` (`"term_depth"`), independently of the ledger's `depth` limit.
  `stored_term` reads dictionary parts, sizes directional tags by their language
  component, and sizes inline integer lexical forms without reconstruction.
  `mint` charges joined bytes before fallible exact string reservation; `reserve`
  charges before fallible vector reservation. Both refund the charge on allocation
  failure (`Dim::Alloc`), whose display names the requested resulting element count.
  `enter` / `leave` track current depth. `spent(DocumentBytes)` and `spent(Depth)`
  are current values, not cumulative totals.
  This additive module does not meter existing query or loading entry points.
- `sparq_core::baseenc::{base58btc_encode, base58btc_encode_into, base58btc_decode, base64url_encode,
  base64url_encode_into, base64url_decode}` are the shared multibase `z` / `u` body codecs; both
  decoders return `Result<Vec<u8>, DecodeError>` and base64url accepts only the one canonical
  unpadded text per byte string.
- `sparq_core::percent::{decode, encode}` are the shared percent-encoding helpers: lenient
  `decode(s, plus_as_space)` (malformed escapes kept verbatim, UTF-8 read lossily) and `encode`
  (everything outside the RFC 3986 unreserved set becomes uppercase `%XX`).
- `sparq_core::strdist::edit_distance(&str, &str) -> usize` computes character-based
  Levenshtein distance for vocabulary and dictionary suggestion ranking.
- `sparq_core::hex::{encode, encode_into, decode}` are the shared base16 helpers (lowercase
  `encode`, either case via `encode_into`, case-insensitive `decode` returning `None` on bad input).
- `sparq_core::json::escape_into(&mut String, &str)` appends JSON string escaping (no quotes) and
  `sparq_core::json::push_string(&mut String, &str)` appends a quoted JSON string literal; the
  hand-written JSON serialisers for results, reports, explain and change streams use them. The
  JSON-LD writers use `sparq_jsonld::json::write_string`.
- `sparq_core::civil::{days_from_civil, civil_from_days, format_utc}` convert proleptic-Gregorian
  dates to and from days since 1970-01-01 and format epoch seconds as a UTC `xsd:dateTime`
  (`YYYY-MM-DDTHH:MM:SSZ`), dependency-free.
- `sparq_core::accept::media_ranges(&str)` parses an `Accept` header into `MediaRange`s
  (lowercased `essence`, weight `q`, `param(name)`, `specificity(media_type)`); a weight that is
  not a valid qvalue is `0`, and quoted parameter values may contain `,` and `;`. Every sparq HTTP
  surface (sparq-server, the Solid / LWS server and its SPARQL endpoint) negotiates with it.
- `pub struct QueryResult { pub vars: Vec<oxrdf::Variable>, pub rows: Vec<Vec<Option<oxrdf::Term>>> }`
  — `len()` / `is_empty()` count solution rows. The layout is **columnar** (the `vars` header is
  stored once, not per cell); index a cell as `result.rows[row][col]` where `col` is the position of
  the variable in `result.vars`, `None` = unbound.
- *(opt-in `query-solution` feature, OFF by default)* `result.solutions()` gives an
  **Oxigraph-shaped** per-solution view — an iterator of borrowed, zero-copy `QuerySolution` values
  (one per row, sharing the `vars` header; no second materialisation, no cloned terms). Each matches
  Oxigraph's `QuerySolution`: `sol.get(var) -> Option<&Term>` (by `&str` name with or without a
  leading `?`, by `oxrdf::VariableRef`/`&Variable`, or by positional `usize`; `None` = absent or
  unbound), `sol.iter()` over the bound `(VariableRef, &Term)` pairs (unbound cells skipped),
  `&sol[var]` (panicking `Index`), plus `variables()` / `values()` / `len()` / `is_empty()`. Use it
  for ergonomic Rust Oxigraph interop / migration; the underlying `{vars, rows}` layout is unchanged.
- Parsing refuses, with an ordinary syntax error, a request whose operators nest more than 512 levels
  deep (256 on wasm32) or whose prefixes and repeated terms expand to far more text than it contains.
  Long chains of `||`, `&&`, `UNION`, `|` or joined groups (also `GRAPH`, `VALUES` and sub-`SELECT`)
  are not limited. Each `OPTIONAL`, `MINUS`, `BIND` or `LATERAL` in a group counts as a level, and so
  does each computed column of a `SELECT`, each computed key of a `GROUP BY` and each join in a run
  that has a `SERVICE`.
- A blank node label belongs to one basic graph pattern. `BIND` and `VALUES` end the
  pattern. A `FILTER` retains it, with a separate pattern inside `EXISTS` or `NOT EXISTS`.
  This also applies to UPDATE, where separate `WHERE` clauses cannot share labels.
- `pub struct QueryBudget { pub ebv_semantics: Option<EbvSemantics>, pub exists_semantics: Option<ExistsSemantics>, pub equality_semantics: Option<EqualitySemantics>, pub deadline: Option<Instant> /*native only*/, pub max_rows: Option<usize>, pub max_bytes: Option<usize>, pub temporal_year_range: Option<(i64, i64)>, pub strict_numeric_capacity: bool, pub canonical_answers: bool, pub cancel: Option<Arc<AtomicBool>> }`
  — `QueryBudget::unlimited()` is the no-op default. `max_rows` caps the working-set ROW count;
  `max_bytes` (`sq-s5is`) is the byte-accounted companion — it prices row WIDTH
  (`rows × vars × size_of::<Id>()`) plus the bytes of query-computed (BIND/aggregate/CONSTRUCT)
  literals, so a few very wide rows or a huge computed literal is bounded where the row cap is
  blind. The triples of a CONSTRUCT or DESCRIBE also count against both, and the N-Triples text
  of the `construct_ntriples*` functions against `max_bytes` on its own. Both are coarse
  cooperative ceilings (checked at operator entry / per outer loop), a
  conservative LOWER bound on heap — not an exact RSS quota; whichever trips first aborts with
  `query budget exceeded (max-rows|max-bytes)`. With `max_bytes: None`, computed strings are
  still bounded (one to 64 MiB, a computed regex pattern to 16 KiB, all held at once to 1 GiB with
  the first 128 bytes of each free) and fail with the same
  `max-bytes` error before allocating; setting `max_bytes` replaces both.
  If a faster plan exceeds a cap, the engine
  retries once with the ordinary plan and returns that outcome. The deadline and cancellation
  flag span both attempts. A limited query can do its work twice, so a query that once
  finished close to its deadline can time out. With the `zk` recorder armed, a limited
  query uses the ordinary plan from the start and records a single attempt.
  SERVICE and registered functions or aggregates also run once, even inside EXISTS.
  An installed spatial provider can still prune pairs in that attempt.
  Built-ins and unary XSD casts still allow retries. Streaming output ends the retry window.
  Tests can use `with_ordinary_plans(|| …)` to compare capped plans on the calling thread.
  `with_cancel(Arc<AtomicBool>)` adds a cross-thread
  cancellation handle; a `Relaxed` store of `true` aborts cooperatively at the next coarse poll with
  `query budget exceeded (cancelled)`. Loops over rows poll the deadline and the flag every few
  hundred rows on each thread; one row's expression is not interrupted. `cancelled_by(flag)` creates an otherwise-unlimited budget.

`temporal_year_range: Some((minimum, maximum))` imposes an explicit
inclusive year capacity when date/dateTime values are evaluated or constructed.
Out-of-range values trigger sticky `query evaluation capacity exceeded (temporal-year)`;
FILTER/BIND/COALESCE and SERVICE byte rollback cannot absorb this query failure.
Malformed values retain ordinary SPARQL expression errors. With `None`, ordinary
comparisons use the native checked range. Canonical comparisons also handle years
beyond that range. An explicit year limit applies in both modes. Capacity-constrained
expression work stays on the calling thread. Nested calls restore their parent's
budget. A proof profile must also validate input and query terms.

By default, temporal comparisons, ORDER BY and MIN/MAX use exact integer-second/borrowed-fraction
keys rather than the approximate epoch cache. Graph keys lazily memoize validated
seconds/flags and borrow fraction slices; ORDER BY retains these keys without
per-comparison reparsing. Forks start with an empty memo; dictionary appends extend
initialized entries only for new temporal IDs. Cold mmap lookup still scans temporal
flags and parses all cached temporal literals; selective cold-read performance remains
unmeasured. See [cache work and benchmark scope](temporal-cache-work.md).

`xsd:time`, the three duration datatypes and the Gregorian ones (`xsd:gYear`, ...) also
compare by value, outside that cache: `"PT60M"^^xsd:duration = "PT1H"^^xsd:duration`.
The order is the partial one of XSD, so `<` between `P1M` and `P30D` is an error, as is
any comparison of a time with a zone against one without at most 14 hours away. `ORDER BY`,
`MIN` and `MAX` place such pairs deterministically. Durations of all three datatypes sort
together. `=` and `<` compare `xsd:hexBinary` and `xsd:base64Binary` by their bytes
(`"FF"^^xsd:hexBinary = "ff"^^xsd:hexBinary`); `ORDER BY`, `MIN` and `MAX` sort them by
their text.
SECONDS preserves all validated
fractional digits as an xsd:decimal result; this does not expand finite decimal
arithmetic. See [exact temporal scope](../zk-query-proofs/references/exact-temporals.md).

`strict_numeric_capacity: true` rejects unsupported numeric consumers as
a sticky whole-query capacity failure; it is `false` by default. It retains the
`i64` integer and `i128` decimal lanes, including the existing bounded decimal
division precision, while refusing arithmetic overflow fallback to floating point.
Relational comparisons (`=`, `!=`, `<`, `<=`, `>`, `>=`) between well-formed
integer/decimal values and `ORDER BY` use exact lexical comparison when the
bounded numeric fast path cannot represent or align the values. They accept
mantissas beyond `i128` in both capacity modes; this does not expand arithmetic.
Other scalar comparisons retain their checked numeric capacity failures.
Direct RDF output, valid unary plus, `isNumeric` and `sameTerm` preserve large
lexicals without asserting arithmetic support. Numeric EBV separately classifies
validated integer/decimal digits exactly, without a floating-point conversion.
Invalid numeric/boolean lexical EBV is false under SPARQL 1.1 §17.2.2;
arithmetic on invalid numeric terms still errors. Constrained expression work
stays on the calling thread. See the [numeric capacity contract](../zk-query-proofs/references/numeric-capacity.md).

`query_prepared_with_budget_detailed`, `construct_prepared_with_budget_detailed`
and `describe_prepared_with_budget_detailed` return `QueryFailure` with typed
`Budget(BudgetExceeded::{Rows, Bytes, Deadline, Cancelled})`,
`Capacity(EvaluationCapacity::{NumericRepresentation, TemporalYear})`, or
`Evaluation(String)`. Causes are captured before the query budget scope is
restored; never infer a category from the diagnostic. Ordinary expression errors
retain SPARQL semantics. Existing String-returning entry points are unchanged.

With the opt-in `zk` feature, `sparq_engine::zk::take_preparation_count()`
returns and resets the thread-local count of algebra preparation attempts,
including failed version checks. This hidden diagnostic is for tests.

Starting with `sparq-spargebra` 0.4.8, `GROUP BY (?x AS ?k)` binds `?k`
for projection and HAVING just like `BIND(?x AS ?k)` followed by `GROUP BY ?k`.
Each alias must be fresh, including when the existing column is unbound.
Use `GROUP BY ?x` to group on the original variable directly.
The parser's default-off `sep-0002-algebra` feature exposes the ADJUST
enum variant for visitors. Parsing that extension requires `sep-0002`,
which is also off by default. The engine's feature `sep-0002` turns it on
and evaluates ADJUST (see "Dates, times and durations" below).

For incremental rule evaluation, `query_bgp_with_pattern_source(graph, patterns,
(index, store), input, budget)` evaluates a basic graph pattern with one
zero-based occurrence reading an alternate `TripleStore`. Build that store
with IDs from `graph`'s dictionary. Pass `None` for the initial solution or
`Some(&pattern)` to join the solutions of an input pattern. The input uses one
`NOW()` instant and has no BASE, even inside a registered function. The
planner can start with a selective scan before joining the input. For cyclic
blocks or input keys spread across scans or triple terms, Leapfrog Triejoin
can restrict matches using key tuples bound in every input row. The final
join preserves duplicate solutions and handles UNDEF. Empty results retain
all input and block variables, including those inside triple terms. The whole
join shares one budget and returns a `QueryResult` or a typed `QueryFailure`.

Use `sparq_engine::is_builtin_cast(iri)` with an IRI string to identify XSD
constructors that take precedence over registered extensions for unary calls.
The argument expression can still be volatile.

SELECT/ASK entry points (each has `_prepared`, `_with_budget`, and `_view` variants):

- `query(&Graph, &str) -> Result<QueryResult, String>` — SELECT (also accepts ASK, returning the
  unit-row encoding: 0 vars, one empty row iff satisfiable).
- `query_json(&Graph, &str) -> Result<String, String>` — SELECT/ASK as SPARQL-1.1 JSON.
- `query_json_chunks_with_budget(&Graph, &str, &QueryBudget) -> Result<Vec<String>, String>` —
  streamed JSON for HTTP bodies, with the order of solutions of `query_json_stream_with_budget`.
- `query_json_stream_with_budget(&Graph, &str, &QueryBudget, sink)` (+ the
  `query_json_stream_prepared_with_budget` no-re-parse variant over a `PreparedQuery`) —
  passes each JSON chunk to `sink` as it becomes available. A bare export such as
  `SELECT ?s ?p ?o WHERE { ?s ?p ?o }` emits complete rows in index order. A large
  SELECT can emit solutions while its last hash, merge or index probe join runs.
  Projection, row filters, DISTINCT, REDUCED, OFFSET and LIMIT can run across blocks
  and UNION branches. The native engine preserves the chosen plan's solution order.
  Use `ORDER BY` to specify the order across plans. Sorting and grouping stay buffered.
  Returning `std::ops::ControlFlow::Break(())` stops delivery and further probe work.
  A budget failure returns `Err` and leaves any partial document unclosed. A plan
  that might be retried under a cap finishes evaluation before it sends a chunk.
- `ask(&Graph, &str) -> Result<bool, String>` — requires an ASK query.
- `count(&Graph, &str) -> Result<usize, String>` — solution count without materialising terms.

Graph-valued forms (return `Vec<oxrdf::Triple>`; `*_ntriples` returns a serialised `String`):

- `construct` / `describe` / `construct_or_describe` (form-agnostic) / `construct_ntriples`
  / `construct_ntriples_prepared_with_budget(&Graph, &PreparedQuery, &QueryBudget)` (CONSTRUCT or
  DESCRIBE, with the serialisation under the budget) / `triples_to_ntriples(&[Triple]) -> String`.
  `DESCRIBE` follows outgoing triples in the active default graph. With
  `DefaultGraphMode::Empty` the description is empty unless a dataset clause
  such as `FROM <urn:g>` supplies a default graph from a visible named graph.

Update (data lives in the default + named graphs):

An operation can end with `;` followed by new `PREFIX` or `BASE` declarations.
For example, `BASE <http://a/> CLEAR GRAPH <g> ; BASE <b/> CLEAR GRAPH <g>`
addresses `http://a/g` then `http://a/b/g`. Declarations stay in force until
replaced. A trailing prologue is valid. A leading `;` is a syntax error. A `VERSION`
in any prologue holds for the whole request; labels that ask for different rules are
refused. In each operation, `IRI("x")` and `URI("x")` use the base in
scope there, including in prepared updates and rendered templates. Absolute
IRIs keep their dot segments. Use `update.base_of(index)` to inspect the
parsed base. When editing the algebra, keep `operation_bases` aligned with
`operations` or leave it empty when all operations use `base_iri`.
An empty pair of templates prints as `INSERT { }` before `WHERE` or `USING`.

- `update(&Graph, &str) -> Result<Graph, String>` — returns a NEW graph (O(n) rebuild).
- `update_in_place(&mut Graph, &str) -> Result<(), String>` — incremental delta-overlay, O(batch);
  WAL-durable for directory-backed graphs. NON-atomic on error: a failing op leaves the earlier
  ops' partial prefix applied (request-level atomicity is the caller's responsibility).
- `update_in_place_atomic(&mut Graph, &str) -> Result<(), String>` (+ `_with_budget`) — request-ATOMIC
  delta-overlay: forks, applies, and commits back ONLY if every op succeeds (else `graph` is left at
  its pre-request state). Use this for SPARQL-1.1 all-or-nothing semantics from a direct library
  consumer without writing your own fork/seal recovery.
- `update_in_place_algebra_with_budget(&mut Graph, &spargebra::Update, reads, authorize, &QueryBudget)`
  — apply an already-parsed update without re-parsing text, so an authorizer applies exactly the
  algebra it checked. `reads: Option<&Arc<FxHashSet<Term>>>` evaluates every WHERE under a read view
  of those graphs (empty default graph). `authorize: Option<&mut WriteAuthorizer>` is called per
  `DELETE`/`INSERT … WHERE` with the graphs its instantiated templates delete from and insert into,
  and per `LOAD` with the graphs that the document adds to, before that operation is applied; an
  `Err` aborts, leaving earlier operations applied.
- `update_graph_scope(&spargebra::Update) -> Option<Vec<Term>>` — analyze the exact parsed
  request before effect capture. `Some(names)` permits `Graph::fork_scoped(&names)`;
  the default graph is always copied. Concrete template, WHERE, USING/WITH and operation
  graph names are included across the whole request. Variable graphs, NAMED/ALL targets, `LOAD`
  without `INTO GRAPH` and SERVICE return `None` and require `Graph::fork()`. So do `BNODE()` and `BNODE(str)`
  anywhere in the request, including nested expressions. They reserve labels against
  the whole destination store even when USING, WITH or a read view narrows WHERE. Use
  `update_in_place_algebra_capturing` on that same algebra, then apply the effects to the
  complete dataset. The atomic helpers retain a full fork because they replace the whole dataset.
- `update_in_place_capturing(&mut Graph, &str, &QueryBudget) -> Result<Vec<UpdateEffect>, String>`
  + `apply_effects(&mut Graph, &[UpdateEffect])` — apply once, capturing the RESOLVED delta, then
  replay it onto a second (e.g. durable mirror) graph WITHOUT re-executing the text. Use this when
  mirroring a sequence of updates so non-deterministic functions (`NOW()`/`RAND()`/`UUID()`/`BNODE()`)
  and `LOAD <remote>` are not re-rolled on the second graph (the server's `--persist` path uses it).
  Durable application syncs one journal frame, with graph creations and removals, before materialization and calls `finish_txn()`;
  WALs and named layout are flushed at checkpoint before retained frames are discarded.
  A failure after that commit point requires reopen and may recover the entire update.
- `where_update_effects(&Graph, &spargebra::Update, reads, &QueryBudget) -> Result<Option<Vec<UpdateEffect>>, String>`
  — the effects of a request that is exactly one `DELETE`/`INSERT … WHERE`, computed read-only (the
  WHERE evaluated once, nothing applied), so a caller can authorize them and then `apply_effects`
  them with no fork. `Ok(None)` for any other request. `where_update_effects_over(active, store, …)`
  evaluates the WHERE over `active`, a dataset derived from `store` (one reader's part of it),
  while `BNODE()` stays fresh in all of `store`, where the effects are to be committed.

Prepared (parse/plan once, execute many):

- `PreparedQuery::parse(&str) -> Result<PreparedQuery, String>` (also `FromStr`, and
  `From<spargebra::Query>` for programmatically built algebra); `query_prepared`, `ask_prepared`,
  `count_prepared`, `construct_prepared`, `describe_prepared` (+ `_with_budget`).
- After rewriting parsed algebra, use `PreparedQuery::from_query_with_versions(query, versions)?.optimize()`
  to validate VERSION labels and apply the same optional pass as `parse`. Numeric and temporal
  capacity checks use the supplied algebra before optimization. Without `algebra-rewrite`,
  `optimize()` leaves the query unchanged. For a restricted dataset, execute with
  `with_view(&view, || query_prepared(view.base, &prepared))`.
- `PreparedQuery::parse_with_transform(sparql, transform)` applies a caller-supplied
  `fn(Query) -> Query` to the parsed algebra before the opt-in `algebra-rewrite`
  pass and retains VERSION announcements. With `params` enabled, each `bind`
  substitutes into the source algebra and reapplies the transform. Numeric
  and temporal capacity limits use the transformed algebra before optimization.
- *(opt-in `params`)* **Parameterized prepared queries — safe value binding (SPARQL-injection
  mitigation, #901).** `PreparedQuery::bind(name, oxrdf::Term) -> Result<PreparedQuery, String>`
  and `PreparedUpdate::{parse, bind}` + `update_prepared` / `update_in_place_prepared`
  (+ `_with_budget`). `bind` substitutes a typed value into a free placeholder variable via a pure
  **algebra rewrite** (`Variable` -> term node), NEVER string concatenation, so a hostile bound
  value cannot alter query structure. Convenience term constructors: `params::value::{iri, string,
  lang_string, typed, blank}`. Fail-closed (rejects an unknown placeholder, a `BIND`/aggregate/
  `VALUES` output, or a blank node in a predicate/graph slot). The placeholder name may be written
  `who`, `?who`, or `$who`. **Always prefer this over building a query string from untrusted input.**

Extension functions (SPARQL 17.6) and dataset views:

- `FunctionRegistry::new()` + `.register(iri, |args: &[Term]| -> Result<Term, String>)`;
  `query_with_functions(&Graph, &str, &FunctionRegistry)` (+ `_and_budget`); `with_functions(&reg, ||
  …)` scopes the registry over ANY other entry point.
- *(opt-in `service-local`)* the ROWS-returning twin of the scalar registry above:
  `LocalServiceRegistry::new()` + `.register(iri, |req: &LocalServiceRequest| ->
  Result<LocalServiceRows, String>)`, scoped by `with_local_services(&reg, || …)`. A registered
  IRI is answered IN PROCESS at `SERVICE <iri> { … }`, before any HTTP transport. See
  "Local SERVICE handlers" below.
- `DatasetView { base: &Graph, named: Arc<FxHashSet<Term>>, default: DefaultGraphMode }`;
  `query_view` / `ask_view` / `count_view` / `query_json_view` (+ `_with_budget`), or
  `with_view(&v, || …)`. Call `sparq_engine::view_empties_default_graph()` to check
  whether the current scope applies `DefaultGraphMode::Empty`. It returns false
  without a view, under `StoreDefault` and inside a named `GRAPH` pattern.
- *(opt-in `window-functions`)* `CustomAggregateRegistry::new()` + `.register(iri, |members:
  &[Option<Term>]| -> Result<Option<Term>, String>)`; `query_with_aggregates(&Graph, &str, &reg)`
  (+ `_and_budget`) parses+installs, `with_aggregates(&reg, || …)` scopes it. Window functions:
  `window::{WindowSpec, WindowFunction, WindowAggregate, WindowFrame, FrameUnit, FrameBound, SortKey,
  apply_window}` (programmatic pass), or `query_over(&Graph, &str)` (+ `_with_budget`) for the inline
  `OVER(…)` query syntax (a source rewrite over the engine; covers `ROW_NUMBER`/`RANK`/`DENSE_RANK`,
  the windowed aggregates `COUNT`/`SUM`/`AVG`/`MIN`/`MAX` (sq-imj8), the offset/positional
  `LAG`/`LEAD(?x[, n[, default]])` and `NTILE(n)` (sq-hqhc), `PARTITION BY`/`ORDER BY`,
  `ROWS`/`RANGE` frames, and a reusable named `WINDOW w AS (…)` clause (sq-hqhc)).

Introspection: `explain(&Graph, &str)` (plan-only) and `explain_analyze(&Graph, &str)` (plan + per-
operator execution trace) return human-readable TEXT (the default). Dry plans follow ASK
simplification, including removal of an outer ORDER BY when only existence matters.
For `GRAPH <g>`, planning uses the visible named graph's indexes and dictionary. For
`GRAPH ?g`, the graph-specific scans and estimates are deferred to execution.

Structured EXPLAIN *(opt-in `explain-json` feature, OFF by default)* — a MACHINE-READABLE plan:
`explain_plan(&Graph, &str)` and `explain_plan_analyze(&Graph, &str)` return a typed `PlanNode` tree
(`operator`, `estimated` cardinality on BGP nodes, and — after ANALYZE — `actual` rows, wall `nanos`,
and the per-operator **q-error** = `max(est/actual, actual/est)`; 1.0 is a perfect estimate, larger is
worse in either direction). `PlanNode::to_json()` emits a hand-written JSON projection (no serde dep);
`PlanNode::max_q_error()` is the whole-plan worst. `SlowQueryRing::new(n)` is a bounded ring keeping the
N worst-by-wall-time analyzed plans (`record` / `push` / `slowest` / `to_json`) for an ops slow-query
view; `slowest_with_time` adds when each was pushed. Honest boundaries: only BGP nodes carry an estimate (the only operators the planner sizes);
q-error is `None` when either count is zero or a value join stopped at its cap.
`nanos` are always zero on wasm32.

Under the same `explain-json` feature, `plan.to_mermaid()` and `plan.to_dot()` return
standalone Mermaid flowchart and Graphviz DOT source, respectively (no new dependencies).
Both show escaped operator labels and parent-to-input edges, with deterministic preorder
IDs (`n0`, `n1`, …) following `children` order. Metrics remain in `to_json()`;
diagram strings end with a newline and contain no Markdown fences.

Persistent planner statistics *(opt-in `persistent-stats`, OFF by default)* are rebuilt explicitly
with `stats::analyze(&graph, saved_store_dir)`. This atomically writes a deterministic `stats.bin`
beside the saved/mmap store containing per-predicate cardinalities and equi-depth subject/object
value histograms. Load it without scanning indexes using `StatsCatalog::load(dir)`, then install it
around queries with `with_stats_catalog(&Arc::new(catalog), || query(&graph, sparql))`. The catalog
changes join estimates/order only; query results are unchanged. `AnalyzeMetrics` exposes stable
triple/predicate/bucket/byte counts for operational checks.

### Canonical answers

Set `QueryBudget.canonical_answers` to `true` at evaluation time. It defaults to `false`.
The setting and `sparq_engine::canonical` need the feature `canonical-answers`, which is on by
default. With `default-features = false`, add it by name.
Missing timezones mean UTC in comparisons of `xsd:dateTime` or `xsd:date` values.
Dates start at local midnight. The terms, `TZ`, `TIMEZONE`, joins, grouping,
`DISTINCT`, `MINUS` and `sameTerm` retain their usual behavior.
Integer arithmetic ends at 64 bits, as in proofs of query answers: a larger operand
counts as a decimal, a larger result is an `xsd:double`, and a cast to a larger integer fails.

The comparison operators recognize numbers, `xsd:string`, `xsd:boolean`,
`xsd:dateTime`, `xsd:date` and language-tagged strings. Well-typed literals of two
of these kinds are unequal, so `1 = "a"` is `false`. Comparing distinct literals
is an error if either has another datatype or is ill-typed. `<` and `>` do not
apply to language-tagged strings.

```rust
use sparq_engine::{canonical, query_with_budget, QueryBudget};
let budget = QueryBudget { canonical_answers: true, ..Default::default() };
let query = "SELECT ?s ?v { ?s <http://ex/age> ?v } ORDER BY DESC(?v)";
let result = query_with_budget(&g, query, &budget).unwrap();
let keys = [(1, true)]; // zero-based column and descending flag
assert!(result.rows.windows(2).all(|w| {
    canonical::row_order(&w[0], &w[1], Some(&keys)).is_le()
}));
```

- `canonical::value_order(Option<&Term>, Option<&Term>)` compares unbound cells,
  blank nodes, IRIs, literals and triple terms, in that order. Literal groups are
  numbers by exact value, strings, booleans, dateTimes, dates, language strings
  by text then lowercase tag, and remaining terms by term order. NaN, ill-typed
  literals and `xsd:dateTimeStamp` fall in the last group. Triple terms compare
  recursively, with term order resolving equal component values.
- `canonical::term_order(&Term, &Term)` orders blank nodes, IRIs, literals and triple
  terms by kind and canonical N-Triples spelling with empty blank node labels.
  `MIN` takes the least term among equal values and `MAX` takes the greatest.
- `canonical::row_order` applies the requested value keys, then ascending term order
  over projected cells (unbound first), then blank node labels. Pass `None` to
  sort by cells alone. The outer SELECT applies these ties before slicing when
  it has an `ORDER BY`. Projection order follows SELECT, or variable names by
  code point for `SELECT *`. Without `ORDER BY`, the engine leaves rows unsorted.
  For inline windows, `query_over_with_budget` uses value keys for peers and
  the same extrema rules.

## Common recipes

**Deterministic blank nodes** — opt in with the engine's
`deterministic-blank-nodes` feature for environments without ambient entropy.
Anonymous query, list and template labels use a reserved parser namespace.
CONSTRUCT selects a namespace disjoint from every blank node in the active
input dataset, including unselected named graphs, and creates distinct template
nodes per solution occurrence. Repeated template labels within one occurrence
still share a node; duplicate solutions keep their own fresh nodes. The option
also applies the query row budget to constructed output triples, rejecting an
excessive result without returning a partial graph.

The output labels are deterministic and local to a result. Independently created
results must be standardized apart before combining their blank-node namespaces;
these labels are not persistent identifiers across query executions. This option
does not canonicalize the result or enable a new SPARQL proof relation by itself.
Native controls: `crates/sparq-engine/tests/deterministic_blank_nodes.rs`.

**Aggregates, GROUP BY / HAVING, subqueries** — standard SPARQL 1.1; no special API:

```rust
sparq_engine::query(&g,
    "SELECT ?p (COUNT(*) AS ?c) WHERE { ?s ?p ?o } GROUP BY ?p HAVING (COUNT(*) >= 2)").unwrap();
// COUNT/SUM/AVG/MIN/MAX/GROUP_CONCAT/SAMPLE; SUM/AVG skip unbound members.
sparq_engine::query(&g,
    "SELECT ?s WHERE { { SELECT ?s WHERE { ?s <http://ex/age> ?a } ORDER BY DESC(?a) LIMIT 1 } }").unwrap();
```

<a id="lateral"></a>**The first few for each solution: `LATERAL`** ([SEP-0006](https://github.com/w3c/sparql-dev/blob/main/SEP/SEP-0006/sep-0006.md),
an extension of SPARQL). `A LATERAL { B }` evaluates `B` for each solution of `A`, whose values `B`
sees. A sub-`SELECT` alone can't do this, because its `LIMIT` counts over all solutions:

```rust
sparq_engine::query(&g, "PREFIX ex: <http://ex/>
    SELECT * WHERE {
      ?team a ex:Team
      LATERAL { SELECT ?team ?member ?age { ?member ex:team ?team ; ex:age ?age } ORDER BY DESC(?age) LIMIT 2 }
    }").unwrap(); // the two oldest members of each team
```

- A sub-`SELECT` has to return the shared variable (`?team` above). Otherwise the `?team` in it is
  another variable, as in every sub-`SELECT`. The same holds for `GROUP BY`.
- `FILTER`, `BIND`, `OPTIONAL` and `MINUS` in `B` see the values of `A`. `BIND … AS` and `VALUES` in
  `B` can't assign a variable of `A`: that is a syntax error.
- A `B` that is an ordinary join is planned and evaluated as one. Otherwise each distinct set of
  values that `B` uses costs one evaluation, which starts from these values. `EXPLAIN` then shows
  `Lateral`, and `EXPLAIN ANALYZE` the sums over all evaluations.
- With `SERVICE` in `B` (feature `service`), the endpoint gets the values in the text of the request,
  and `SERVICE ?endpoint` can take its address from `A`. Unless it is an ordinary join, each distinct
  set of values is one request. A limit on requests is checked before the first.
- A query with `LATERAL` has no zero-knowledge trace.

`GROUP_CONCAT` skips unbound members. An expression error or a bound blank node or
triple term leaves the aggregate unbound, including with `DISTINCT`. IRIs and literals
contribute their `STR` values. This applies with either setting of `canonical_answers`.

*Aggregates over an EMPTY result* (SPARQL 1.1 §18.5.1, pinned by the engine's
`aggregate_empty_semantics` tests and the W3C `agg-empty-group-*` conformance cases):

- **No `GROUP BY`** ⇒ the whole result is ONE implicit group, so you get exactly **one** row
  even when nothing matched. In it: `COUNT(*)`/`COUNT(?x)`/`SUM(?x)`/`AVG(?x)` are
  **`"0"^^xsd:integer`** (a *bound* `0`), `GROUP_CONCAT(?x)` is the empty string `""`, and
  `MIN`/`MAX`/`SAMPLE` are **unbound** (an empty-set error surfaces as an unbound cell).
  Mind the split: `SUM`/`AVG` over empty are `0`, not unbound — so `COALESCE(SUM(?x), 0)`
  returns `0` because `SUM` already returned a bound `0`.
- **With `GROUP BY`** ⇒ an empty input has **zero groups**, so you get **zero** rows (the
  single-implicit-group rule applies only when no `GROUP BY` is written).

`MIN` and `MAX` return a selected input term: they preserve lexical forms
such as `"01"^^xsd:integer` and the selected datatype. Arithmetic aggregates retain
their existing promotion behavior.

**Builtin value/error boundaries** — `isNumeric` checks lexical grammar and integer
subtype facets, including `xsd:byte` range, separately from arithmetic capacity.
Integer arithmetic, `SUM` and casts to `xsd:integer` are exact up to 128 bits
(`i128`), so `9223372036854775807 + 1` is `9223372036854775808`. A result of
integers beyond that is an `xsd:double`. Integer casts truncate toward zero;
casts beyond 128 bits become expression errors (unbound BIND or projected cells,
excluded FILTER rows). A longer valid integer is still numeric.
`xsd:string` of a double or float has plain
digits from 0.000001 up to below 1000000 (`xsd:string(1.5e2)` is `"150"`) and the
canonical form otherwise (`"1.0E7"`); `STR` keeps the form of the literal. `xsd:dateTime`
of an `xsd:date` is its midnight. `SUBSTR` requires valid integer or derived
integer start/length operands, rejecting decimal, float, double and invalid facets.
This follows SPARQL's declared integer argument signature; the linked XPath
`substring` function has a wider numeric signature, so this is an explicit
SPARQL signature interpretation rather than a claim about all XPath calls.
Its integer arguments clip
its original one-based interval, so `SUBSTR("abcd", -1, 3)` yields `"a"`.

**Dates, times and durations** can be calculated with if the cargo feature `sep-0002` is on.
It is off in the library, and on in `sparq-cli`, `sparq-server` and the Python package. It
follows SEP-0002, a proposal of the SPARQL community group, and the rules of XPath behind it.
SPARQL 1.1 leaves room for such operators (§17.3.1), so another engine may report an error.

| Expression | Result |
| --- | --- |
| `"2024-01-31"^^xsd:date + "P1M"^^xsd:yearMonthDuration` | `2024-02-29`, the last day of the shorter month |
| `?end - ?start`, both `xsd:dateTime`, `xsd:date` or `xsd:time` | an `xsd:dayTimeDuration` such as `P1DT2H` |
| `"PT2H"^^xsd:dayTimeDuration * 1.5`, also `/ 1.5` | `PT3H` |
| `"P1D"^^xsd:dayTimeDuration / "PT1H"^^xsd:dayTimeDuration` | `24.0`, an `xsd:decimal` |
| `YEAR`, `MONTH`, `DAY`, `TIMEZONE`, `TZ` of an `xsd:date` | as for an `xsd:dateTime` |
| `HOURS`, `MINUTES`, `SECONDS`, `TIMEZONE`, `TZ` of an `xsd:time` | as for an `xsd:dateTime` |
| `ADJUST("10:00:00Z"^^xsd:time, "PT2H"^^xsd:dayTimeDuration)` | `12:00:00+02:00`, the same instant in that time zone |
| `xsd:time(?dateTime)` | the time of day |
| `xsd:duration(?x)`, `xsd:dayTimeDuration(?x)`, `xsd:yearMonthDuration(?x)` | the duration in a string, or the part of a duration that the datatype can hold |

A point of time keeps its time zone. `?end - ?start` is an error if only one of them has a time
zone. An `xsd:duration` can be added to a point of time or to another duration, which XPath does
not allow, but not multiplied. `P1M` minus `P1D` is an error, because a duration has one sign.
`ADJUST` gives its time zone to a value without one, and takes whole minutes up to 14 hours.
`SUM` and `AVG` take numbers or durations, but not both in one group: `SUM(?end - ?start)`
is the total time. Of nothing they are `0`, as without the feature. `canonical_answers` keeps
all of this an error, and so do proofs, which follow SPARQL 1.1.

Date accessors require typed dateTime operands (or dates and times, as above), and
calendar/timezone validation is shared with stored comparison caches. Valid `24:00:00`
exposes next-day components and hour zero. Ill-typed or malformed Unicode literals
fail soft. These controls target the published SPARQL 1.1 Recommendation and
the current snapshot's datatype rules; they do not establish complete builtin conformance.
Numeric integer facets retain XSD 1.1 sign handling (including `+1` and `-0` for
unsigned types), consistent with RDF 1.1's datatype reference. Temporal parsing
still uses its documented XSD 1.0 year-zero rule; this is not a uniform XSD version claim.

Unary plus validates numeric lexical forms and facets before returning its
operand unchanged, preserving valid derived datatypes and large numeric lexical
forms. This follows the mapped [XPath unary-plus definition](https://www.w3.org/TR/2007/REC-xpath-functions-20070123/#func-numeric-unary-plus).
Identity-comparison regressions distinguish this guard from tests that already
validated operands in later arithmetic. PyOxigraph 0.5.11 also accepts the
invalid-byte identity example; that interoperability difference does not change
the numeric-operand golden. String casts collapse only XML whitespace, so NBSP
does not disappear before integer, decimal, float, double or boolean validation.
Raw typed literals are checked verbatim: `" true "^^xsd:boolean` and
`" 1 "^^xsd:integer` are ill-typed. They retain their RDF identity, but have false
EBV under the published 2013 Recommendation; numeric interpretation and typed
casts reject them. String constructors still normalize XML boundary whitespace.
See [raw literal semantics](raw-literal-whitespace.md) for the source definitions,
old-test correction record and the separate SPARQL 1.2 EBV boundary.
The shared matrix contains regression and positive controls as well as
guard-discriminating cases; its size is not a count of independently fixed bugs.

**Property paths** (all 8 operators: `/  | ^  *  +  ?` and `!(…)` negated sets) — write them inline:

```rust
sparq_engine::query(&g,
    "PREFIX ex: <http://ex/> SELECT ?x WHERE { ex:alice ex:knows+ ?x }").unwrap();   // transitive
```

For a positive numeric object, `?s ex:p +1` matches the literal
`"+1"^^xsd:integer`. To follow one or more edges to `1`, write `?s ex:p+ 1`.
The space after `+` separates the path modifier from the number.

<!-- Shared expression correlation and path bag semantics. -->
Alternatives preserve duplicate solutions: `ex:p|ex:p` contributes each matching
edge twice. Sequences multiply compatible occurrences; `DISTINCT` removes duplicates
when requested. Reachability operators (`*`, `+`, `?`) retain endpoint set semantics.
Sequence midpoints are existential. `COUNT(*)` counts matching routes and
`COUNT(DISTINCT *)` deduplicates the resulting solution mappings.
Nullable paths distinguish concrete RDF terms from variables under the published
SPARQL 1.1 endpoint rules. For example, on an empty graph, `<urn:x> (ex:p*|ex:p*)
?o` returns two bindings of `?o` to `<urn:x>`, whereas `?s ex:p* ?o` returns none.
A sequence's fresh midpoint remains a variable even when the engine knows its
value. Join and OPTIONAL substitution falls back to ordinary evaluation when
substituting an endpoint could introduce an invalid zero-length solution; this
can increase work for small-side joins involving nullable paths. Query row
budgets also bound repeated constant-seed results.

Join-driven IRI substitution is limited to positive BGP/path/join/UNION shapes.
A FILTER admits substitution only when every pushed variable is guaranteed bound
in its own input; EXISTS, volatile and custom expression calls decline this path.
MINUS, OPTIONAL, VALUES/BIND, subquery projection, grouping, solution modifiers and
graph/service boundaries also use ordinary evaluation. This preserves local
variable scopes, MINUS domains and the complete right-side matching relation.
Path endpoints with triple terms also decline substitution: variable decomposition
inside triple terms belongs to BGP matching, and optimization must preserve a
path evaluation error instead of grounding an unsupported endpoint.
Both ordinary small-side joins and the theta anti-join seed path apply the same
eligibility rules, and can consequently do more work for complex right operands.
Eligible positive BGPs and non-nullable paths retain constant-seeded scans.
Negated property sets use existential predicate matching: two allowed predicates
connecting the same endpoints yield one mapping per direction. A forward/reverse
alternative still combines its two directional result sets with bag semantics.

`FILTER EXISTS` and `FILTER NOT EXISTS` evaluate inner expressions with bound outer
terms, including variables that occur only inside an inner `FILTER`. This also preserves
blank-node identity and computed literal values across the inner vocabulary boundary.
These fixes do not establish complete conformance for every correlated algebra form.

**Materialized full paths** (opt-in `paths` feature) — unlike standard SPARQL property paths,
this programmatic API returns every intermediate node and edge. `Shortest` returns all tied
minimum-length paths per endpoint pair; `All` requires a finite `max_length` and returns simple
paths up to that bound. Set `cyclic: true` to request only non-empty paths returning to their start.

```rust
// Cargo.toml: sparq-engine = { version = "0.1", features = ["paths"] }
use oxrdf::{NamedNode, Term};
use sparq_engine::{enumerate_paths, Endpoint, PathMode, PathSpec, Via};

let paths = enumerate_paths(&g, &PathSpec {
    mode: PathMode::Shortest,
    cyclic: false,
    start: Some(Endpoint::Node(Term::NamedNode(NamedNode::new("http://ex/alice")?))),
    end: Some(Endpoint::Node(Term::NamedNode(NamedNode::new("http://ex/bob")?))),
    via: Via::Predicate(NamedNode::new("http://ex/knows")?),
    max_length: None,
})?;
assert!(paths.iter().all(|path| path.nodes.len() == path.edges.len() + 1));
# Ok::<(), Box<dyn std::error::Error>>(())
```

Each endpoint is `None` (unrestricted), `Endpoint::Node` (one fixed node), or `Endpoint::Pattern`
— a SPARQL group graph pattern plus the pattern variable whose bindings are the candidate nodes.
The pattern is evaluated once into a deterministic candidate set; solutions leaving that variable
unbound, or binding a term absent from the graph, contribute no candidate. In the dedicated syntax
the endpoint variable declared just before `=` is the one the pattern must bind, so write
`START ?s = { ?s a ex:Person }`; a pattern that never binds it is a loud error.

`PathSpec::via` also accepts `Via::Pattern`, whose SPARQL group graph pattern must bind the
reserved `?from` and `?to` endpoint variables. The pattern is evaluated once to materialize the
edge relation. In the dedicated syntax, write `VIA { ?from ex:knows/ex:memberOf ?to }`. Because a
pattern has no single predicate term, each returned `?edge` is the canonicalized pattern source as
an `xsd:string` literal (and therefore contains no blank nodes).

The same feature exposes a dedicated non-standard query form through `query_paths` and
`explain_paths` (which renders the mode, cyclicity, START/END restriction, VIA and MAX LENGTH).
It is intentionally rejected by the ordinary `query` entry point:

```rust
let result = sparq_engine::query_paths(&g,
    "PREFIX ex: <http://ex/> PATHS SHORTEST START ?s = ex:alice END ?e = ex:bob VIA ex:knows")?;
// Columns: ?s ?e ?pathIndex ?hopIndex ?node ?edge; one row per traversed hop.
let plan = sparq_engine::explain_paths(&g,
    "PREFIX ex: <http://ex/> PATHS SHORTEST START ?s = ex:alice END ?e = ex:bob VIA ex:knows")?;
assert!(plan.starts_with("Paths mode=shortest"));
# Ok::<(), Box<dyn std::error::Error>>(())
```

**RDF 1.2 triple terms** (`<<( s p o )>>`) — stored structurally; patterns with variables
inside the triple term match. Load with the `rdf-12` feature enabled on oxrdf/oxttl (default in
this workspace). In Turtle/TriG you can write the reified triple `<< s p o >>` (the
`reifiedTriple` sugar; subject or object position, optionally `<< s p o ~ reifier >>`) or the
annotation block `s p o {| … |}` (which also **asserts** the base triple); both desugar to the
standard `rdf:reifies <<( s p o )>>` form. The triple term `<<( s p o )>>` itself (the `tripleTerm`
production) is **object-position only** (RDF 1.2). See the SPARQL 1.2 triple-term
functions `TRIPLE`/`isTRIPLE`/`SUBJECT`/`PREDICATE`/`OBJECT` for constructing/decomposing them.

```rust
let g = Graph::load_str(
    r#"@prefix ex: <http://ex/> . << ex:alice ex:age 30 >> ex:certainty 0.9 ."#, "turtle").unwrap();
sparq_engine::query(&g,
    "PREFIX ex: <http://ex/> SELECT ?s ?o ?c WHERE { << ?s ex:age ?o >> ex:certainty ?c }").unwrap();
// Annotation-block form (asserts ex:alice ex:age 30 AND records the certainty reifier):
let g2 = Graph::load_str(
    r#"@prefix ex: <http://ex/> . ex:alice ex:age 30 {| ex:certainty 0.9 |} ."#, "turtle").unwrap();
```

**Custom extension functions** — register Rust closures under function IRIs, then `query_with_functions`:

```rust
use oxrdf::{Literal, Term};
use sparq_engine::{query_with_functions, FunctionRegistry};

let mut reg = FunctionRegistry::new();
reg.register("http://ex/fn#double", |args: &[Term]| {
    let [Term::Literal(l)] = args else { return Err("double() expects 1 literal".into()) };
    let n: i64 = l.value().parse().map_err(|e| format!("double(): {e}"))?;
    Ok(Term::Literal(Literal::from(n * 2)))
});
let r = query_with_functions(&g,
    "PREFIX fn: <http://ex/fn#> SELECT ?d WHERE { ?s <http://ex/age> ?a . BIND(fn:double(?a) AS ?d) }",
    &reg).unwrap();
// To use the registry with ANOTHER entry point: with_functions(&reg, || sparq_engine::ask(&g, q))
```

**Local `SERVICE` handlers** (opt-in `service-local` feature; `sq-lsp7k.2.2`) — the ROWS-returning
extension seam. `FunctionRegistry` is scalar (terms in, ONE term out); some extensions must return a
whole RELATION, and SPARQL already has the syntax for "evaluate this group elsewhere and join the
solutions back". Register a handler under a SERVICE IRI and the executor answers
`SERVICE <iri> { … }` from it — **before** any HTTP transport is constructed — interning the
returned rows against the query's dictionaries exactly as `VALUES` does and joining them into the
surrounding query:

```rust
// Cargo.toml: sparq-engine = { version = "0.1", features = ["service-local"] }
use oxrdf::{Literal, Term, Variable};
use sparq_engine::{query, with_local_services, LocalServiceRegistry, LocalServiceRows};

let mut reg = LocalServiceRegistry::new();
reg.register("urn:ex:squares", |_req| {
    // The request describes the SERVICE group: .service() / .vars() / .patterns() / .query().
    let n = Variable::new("n").unwrap();
    let sq = Variable::new("sq").unwrap();
    let rows = (1i64..=3)
        .map(|i| vec![Some(Term::from(Literal::from(i))), Some(Term::from(Literal::from(i * i)))])
        .collect();
    Ok(LocalServiceRows::new(vec![n, sq], rows))
});
let r = with_local_services(&reg, || {
    query(&g, "SELECT ?n ?sq WHERE { SERVICE <urn:ex:squares> { ?n <urn:ex:sq> ?sq } }")
}).unwrap();
```

- **Request.** `LocalServiceRequest::{service, vars, query, patterns}`. `vars()` is the group's
  in-scope variables (first-occurrence order); `query()` is the group rendered as
  `SELECT * WHERE { … }` — byte-for-byte what the HTTP transport would have POSTed; `patterns()` is
  the table-function argument channel — the group decomposed into `LocalServicePattern { subject,
  predicate, object }` of `LocalServiceSlot::{Term, Var}`, where the CONSTANT slots are the
  pre-bound arguments. Decomposition is all-or-nothing: it is non-empty ONLY for a flat BGP, EMPTY
  for any richer group (OPTIONAL/UNION/FILTER/sub-SELECT/paths/triple terms), so a handler can
  never mistake a partial view for the whole group. Such a handler works from `query()`.
- **Response.** `LocalServiceRows { vars, rows }` (`new` / `empty` / `validate`); each row is
  `vars.len()` cells wide with `None` for UNBOUND, over a SUBSET of `req.vars()`. A duplicate header
  variable, a ragged row, or a column NOT in scope in the SERVICE group is reported as a SERVICE
  failure, never silently mangled: the relation must be one the group itself could have produced, or
  an out-of-scope column would join against a same-named variable of the SURROUNDING query. The
  EMPTY relation makes the surrounding join empty — it is NOT the join identity.
- **Errors / `SILENT`.** A handler `Err` is a hard query error; under `SERVICE SILENT` it is
  swallowed and yields the join identity so the surrounding solutions survive — identical to how a
  remote failure degrades. Terms interned before a swallowed failure are rolled back and their
  byte-budget charge refunded, so `SILENT` is resource-neutral.
- **Egress / SSRF.** The intercept is upstream of the transport, so a handled SERVICE performs no
  network I/O and the default-deny egress allowlist is never consulted — there is nothing to
  consult it about. This can only ever REMOVE outbound reach: an IRI that MISSES the registry falls
  through to the unchanged `service` HTTP path where the allowlist still applies in full.
  Registering an IRI therefore SHADOWS the remote endpoint of the same IRI for the install's scope.
  A handler is arbitrary in-process code, exactly like a `FunctionRegistry` closure — the engine
  neither sandboxes it nor polices sockets IT opens; that is the application's choice, made when it
  linked the handler in.
- **Composition.** `service-local` and `service` are independent and compose; `service-local` alone
  gives local handlers with NO HTTP/TLS stack compiled (an unregistered IRI is then the same
  "unsupported graph pattern" error the fully-feature-off build gives it). The registry is
  thread-local and propagated into the engine's rayon workers, so a `SERVICE` nested under
  `FILTER EXISTS` still sees it.
- **v1 scope-outs.** Only a CONCRETE `SERVICE <iri>` dispatches locally — `SERVICE ?ep { … }` keeps
  its existing behaviour even when `?ep` binds a registered IRI. No bindings are pushed INTO a
  handler: the SERVICE bind-join (`VALUES` pushdown) explicitly DECLINES for a registered IRI, so
  the handler is evaluated once, unbound, and the outer join happens locally.

**Custom aggregate registry** (opt-in `window-functions` feature) — register a Rust closure as a
named aggregate IRI, then call it from a real SPARQL `GROUP BY`. Unlike a scalar extension function,
the closure FOLDS the group's per-member values (`None` ≡ unbound for that member) into one term:

```rust
// Cargo.toml: sparq-engine = { version = "0.1", features = ["window-functions"] }
use oxrdf::{Literal, Term};
use sparq_engine::{query_with_aggregates, CustomAggregateRegistry};

let mut reg = CustomAggregateRegistry::new();
reg.register("http://ex/agg#product", |members: &[Option<Term>]| {
    let mut acc: i64 = 1;
    for m in members { if let Some(Term::Literal(l)) = m { acc *= l.value().parse::<i64>().map_err(|e| e.to_string())?; } }
    Ok(Some(Term::Literal(Literal::from(acc))))
});
let r = query_with_aggregates(&g,
    "PREFIX ex: <http://ex/> PREFIX agg: <http://ex/agg#> \
     SELECT ?d (agg:product(?s) AS ?p) WHERE { ?x ex:dept ?d ; ex:sales ?s } GROUP BY ?d",
    &reg).unwrap();
// query_with_aggregates DECLARES every registry IRI to the parser (so `agg:product(?s)` parses as an
// aggregate, not a scalar call) AND installs the registry for evaluation. `with_aggregates(&reg, ||..)`
// is the scoped form (composes with with_functions / with_view).
// CAVEAT: a `DISTINCT` custom aggregate (`agg:product(DISTINCT ?s)`) does not currently PARSE in the
// vendored spargebra (a parser limitation, tracked as a follow-up bead); non-DISTINCT works.
```

**`MULTIPLICITY()` inside an aggregate** (no feature needed; default build) — a **NON-STANDARD
extension** exposing the SPARQL 1.2 algebra's `multiplicity(μ|Ω)` device (which replaced the informal
`card[Ω](μ)`). It is a zero-argument builtin valid ONLY inside an aggregate's argument expression: it
evaluates to the bag cardinality of the current group member's solution within its group multiset.
W3C SPARQL 1.2 defines `multiplicity` only as an algebra/semantics device — there is **no callable
`multiplicity()` builtin in the rec and no conformance test for it** — so this is a sparq extension,
not a 1.2-conformance feature.

```rust
// A sub-SELECT projecting away the subject collapses several rows to identical solutions
// (bag semantics), so the group's distinct member carries a multiplicity > 1.
let g = Graph::load_str(
    "@prefix ex: <http://ex/> . ex:a ex:v 10 . ex:b ex:v 10 . ex:c ex:v 10 . ex:d ex:v 20 . ex:e ex:v 20 .",
    "turtle").unwrap();
// SUM(?x * MULTIPLICITY()) folds the DISTINCT solutions {10(×3), 20(×2)} = 10·3 + 20·2 = 70,
// which equals plain SUM(?x) over the bag {10,10,10,20,20}. This is the whole point of the device.
let r = sparq_engine::query(&g,
    "PREFIX ex: <http://ex/> SELECT (SUM(?x * MULTIPLICITY()) AS ?w) WHERE { SELECT ?x WHERE { ?s ex:v ?x } }").unwrap();
```

Semantics: when an aggregate argument calls `MULTIPLICITY()`, sparq folds the group's **distinct**
solutions, each weighted by its bag cardinality (per the Set-Function algebra), so a value occurring
`k` times contributes `k·x`, not `k²·x`. Outside an aggregate (e.g. a plain `BIND`) `MULTIPLICITY()`
is an expression error → unbound. An aggregate that never mentions it is byte-for-byte unchanged.

**Window functions** (opt-in `window-functions` feature) — **NON-STANDARD extension**: SPARQL has no
W3C-REC `OVER (PARTITION BY … ORDER BY …)` syntax, so sparq exposes windowing two ways, both following
the SQL:2003 window model (the surface Stardog / AnzoGraph expose) and neither touching the engine's
W3C-conformance SPARQL surface.

*(a) Programmatic pass over a `QueryResult`* — the full surface. Run an ordinary SELECT, then apply a
`WindowSpec` (`ROW_NUMBER` / `RANK` / `DENSE_RANK`; the offset/positional `Lag` / `Lead` / `Ntile`
(sq-hqhc); or a windowed aggregate over the whole partition, or — sq-imj8 — over an explicit
`ROWS`/`RANGE` frame). One column is appended and row order is preserved.

For both window entry points, ascending `ORDER BY` places valid numeric literals before
other literals. It compares numeric values exactly when their floating-point images tie,
so numeric keys with equal values compare equal across lexical spellings and numeric
datatypes. Other literals, including ill-typed numerics, compare by datatype, language tag,
and lexical form.

`SUM` and `AVG` over a window calculate as the plain aggregates do: integers and decimals stay
exact, and a value that can't be added, such as the string `"5"`, leaves the frame without an
answer. Unbound cells don't count, and `AVG` of a frame without values is unbound.

```rust
use sparq_engine::window::{apply_window, SortKey, WindowFunction, WindowSpec};
use oxrdf::Variable;

let result = sparq_engine::query(&g, "SELECT ?emp ?dept ?sales WHERE { … }").unwrap();
let spec = WindowSpec {
    partition_by: vec![Variable::new("dept").unwrap()],
    order_by: vec![SortKey::desc(Variable::new("sales").unwrap())],
    function: WindowFunction::Rank,            // RANK() over (PARTITION BY ?dept ORDER BY ?sales DESC)
    frame: None,                               // a frame applies only to an Aggregate (None = whole partition)
    new_var: Variable::new("rank").unwrap(),
};
let ranked = apply_window(&result, &spec).unwrap(); // ?rank appended; RANK has gaps after ties
// Windowed aggregate over a FRAME (sq-imj8): a running total is
//   WindowFunction::Aggregate { agg: WindowAggregate::Sum, of }
//   + frame: Some(WindowFrame::rows_running())  // ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW
// `WindowFrame { unit: FrameUnit::Rows|Range, start, end }` with `FrameBound::{UnboundedPreceding,
// Preceding(n), CurrentRow, Following(n), UnboundedFollowing}`; RANGE bounds are peer-group based
// (no numeric RANGE offset). `frame: None` keeps the whole-partition default.
```

*(b) Inline `OVER(…)` query syntax* (sq-h564) — write the window directly in the SELECT projection and
run it with `query_over` / `query_over_with_budget`. This is a **source rewrite in front of the engine**
(it does NOT change the vendored `spargebra` parser): `query_over` lifts each `(FN() OVER (…) AS ?out)`
item out of the projection, runs the window-stripped SELECT through the ordinary engine, applies the
programmatic pass above, then reprojects. **Covered subset:** the ranking functions `ROW_NUMBER()`,
`RANK()`, `DENSE_RANK()`, the windowed aggregates `COUNT(?x)` / `SUM(?x)` / `AVG(?x)` / `MIN(?x)` /
`MAX(?x)` (sq-imj8 — single `?var` argument; case-insensitive), and the offset/positional functions
`LAG(?x[, n[, default]])` / `LEAD(…)` / `NTILE(n)` (sq-hqhc). A spec can be reused via a named
`WINDOW w AS (…)` clause and `OVER w` (sq-hqhc). `PARTITION BY ?v …`, `ORDER BY` over
projected variables **or computed expressions** (sq-c1jv) — e.g. `ORDER BY (?a + ?b)`, `DESC(?sales + 0)`,
`STRLEN(?s)`; each expression is bound to a fresh helper var in the rewritten inner SELECT and dropped
from the output — in both `DESC(…)` and `… DESC` spellings, an explicit `ROWS`/`RANGE` frame on an
aggregate (sq-imj8 — `ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW`, `ROWS n PRECEDING`,
`RANGE BETWEEN … AND CURRENT ROW`, etc.), multiple window columns, and `SELECT *`. A query with no
`OVER` clause is run unchanged (so `query_over` is a strict superset of `query` for non-window queries):

```rust
// Cargo.toml: sparq-engine = { version = "0.1", features = ["window-functions"] }
let r = sparq_engine::query_over(&g,
    "PREFIX ex: <http://ex/> \
     SELECT ?emp (ROW_NUMBER() OVER (PARTITION BY ?dept ORDER BY DESC(?sales)) AS ?rn) \
     WHERE { ?emp ex:dept ?dept ; ex:sales ?sales }").unwrap(); // ?rn = per-?dept rank, descending by ?sales
```

**Inline-OVER caveats (HONEST):** the `OVER` surface (and the `WINDOW` clause) is a sparq extension, not
W3C SPARQL, recognised ONLY on the `query_over` entry point (a `(… OVER …)` clause / `WINDOW` clause is
still a parse error on `query`/the standard surface). A ranking function call must be empty
(`ROW_NUMBER()`); a windowed aggregate takes a single `?var` argument (`SUM(?x)`); `LAG`/`LEAD` take a
bare `?var` plus an optional integer offset and a constant default, `NTILE` a positive integer; the
`AS ?out` alias is required. The `OVER` operand is either an inline `(…)` spec or a name bound by a
trailing `WINDOW name AS (…)` clause. `ORDER BY` keys may be projected variables OR computed expressions
(sq-c1jv) but `PARTITION BY` keys must be projected variables. A `ROWS`/`RANGE` frame is valid only on an
aggregate (a frame on a ranking or offset function errors), and `RANGE` supports only the peer-group
bounds (`UNBOUNDED …` / `CURRENT ROW`), not a numeric `RANGE n PRECEDING` offset. **Deferred
(programmatic API only, beaded):** a `DISTINCT` windowed aggregate (`COUNT(DISTINCT ?x) OVER …`), an
aggregate / `LAG`/`LEAD` argument over a computed-expression, numeric `RANGE` offsets, and `PARTITION BY`
over a computed expression.

**Budgets / timeouts / ASK-style early exit** — a `QueryBudget` is checked cooperatively at coarse
sites; tripping it fails with `"query budget exceeded (timeout)"` / `"... (max-rows)"` /
`"... (max-bytes)"` / `"... (cancelled)"`. The budget bounds result SERIALISATION as well as
evaluation (`sq-yfcu2`): a SELECT-JSON body whose deadline falls due while the (already
materialised) result is being written out is reported as the budget error, not returned as a
complete-but-late result — on the streamed entry points some chunks may already have reached the
sink when the trip is detected. A SELECT-JSON budget already expired or cancelled
at evaluator entry refuses before scanning, queuing Rayon work, or emitting any chunks:

```rust
use sparq_engine::QueryBudget;
use std::sync::{Arc, atomic::AtomicBool};
let cancel = Arc::new(AtomicBool::new(false));
let budget = QueryBudget {
    max_rows: Some(10_000),
    max_bytes: Some(64 << 20), // byte-accounted companion (sq-s5is); None = off
    #[cfg(not(target_arch = "wasm32"))]
    deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(2)),
    ..QueryBudget::unlimited()
}.with_cancel(Arc::clone(&cancel));
let r = sparq_engine::query_with_budget(&g, "SELECT * WHERE { ?s ?p ?o }", &budget);
// Another thread may call cancel.store(true, std::sync::atomic::Ordering::Relaxed).
// For existence checks prefer ask()/ASK — it streams under an implicit LIMIT 1 (cheapest early exit).
```

A nested public query from an extension callback uses an independent child
budget, including an unlimited budget when none is supplied; it temporarily shadows the outer
budget rather than combining limits. After the child returns, returns an error, or unwinds,
the outer scope resumes with its complete limits, cancellation handle, byte-accounting state,
and any previously recorded budget error restored. Its deadline and cancellation are checked
at the next outer poll. This does not interrupt arbitrary callback work or pool resource limits
across nested queries; an aborting panic has no continuation.

**Named-graph dataset view** (zero-copy restriction; a non-visible graph is indistinguishable from
an absent one):

```rust
use std::sync::Arc;
use oxrdf::{NamedNode, Term};
use sparq_engine::{DatasetView, DefaultGraphMode, FxHashSet, query_view};

let store = Graph::load_dataset(nquads, "nquads").unwrap();
let visible: Arc<FxHashSet<Term>> =
    Arc::new([Term::NamedNode(NamedNode::new("http://ex/g1").unwrap())].into_iter().collect());
let v = DatasetView { base: &store, named: visible, default: DefaultGraphMode::StoreDefault };
let r = query_view(&v, "SELECT ?s WHERE { GRAPH ?g { ?s ?p ?o } }").unwrap(); // only g1 visible
```

To learn which graphs a query read, for example to tell a user which sources an
answer rests on, enable the `read-trace` feature:

```rust
use sparq_engine::{query, with_read_trace, ReadTrace};

let trace = ReadTrace::new(100); // keeps at most 100 graph names
let r = with_read_trace(&trace, || query(&store, "SELECT ?s WHERE { GRAPH ?g { ?s ?p ?o } }"))?;
let reads = trace.reads(); // GraphReads { default_graph, named, truncated }
```

A graph that is not listed did not influence the answer, unless `truncated` is
set. A listed graph was read, which does not mean that it contributed a solution:
`GRAPH ?g` reads every graph it tries. Graphs that a `DatasetView` hides are never
listed. What an update or a remote `SERVICE` reads is not recorded.

Nested `GRAPH` patterns preserve the query's active dataset catalog while
switching the active graph. Constant and variable graph names can select another
named graph from that catalog, including an empty graph. `FROM NAMED` restrictions
continue to apply at every nesting level; graph-name bindings retain normal join
compatibility and result multiplicity. The evaluator borrows this catalog in its
per-query context rather than cloning graphs or using global dataset state.

Read-query `FROM` builds an RDF merge: blank nodes are renamed consistently
within each source graph and kept distinct between source graphs and preserved
`FROM NAMED` graphs. `GRAPH` alone preserves source dataset identity. Repeated
`FROM` IRIs use one stored snapshot per distinct IRI; this acquisition policy is
explicit because [SPARQL 1.1 §13.2.3](https://www.w3.org/TR/2013/REC-sparql11-query-20130321/#specifyingDataset)
does not prescribe blank-node identity for repeated dataset-clause references.
The merge applies to SELECT/ASK and graph-producing queries; it does not define
SPARQL Update `USING` identity behavior.

## Gotchas / feature flags / prerequisites

- **Errors are `String`** — both SPARQL parse errors and evaluation/type errors. SPARQL is parsed by
  (a vendored) `spargebra` with `sparql-12` + `sep-0006`.
- **Only SELECT/ASK** go through `query`/`query_json`/`count`; CONSTRUCT/DESCRIBE have their own
  functions, and a form mismatch is a clean `Err` (e.g. `ask()` on a SELECT).
- **Integer and decimal EBV and comparisons** preserve the distinction between zero
  and nonzero values. In FILTER and BIND, a tiny positive decimal satisfies
  `?v > 0` and `?v > 0.0`. With an `xsd:float` or `xsd:double` operand, promotion
  can round the decimal to zero, making `?v > 0e0` false.
  A single-pattern `?v OP const` numeric FILTER normally uses the floating-point cache.
  Stored terms, locally computed terms and decimal constants share the
  [cache admission rules](../data-formats/SKILL.md#literal-validity-and-cache-eligibility).
  A nonzero decimal that rounds to zero or a subnormal, or a decimal with more
  than `f64::DIGITS` significant digits, bypasses the cache. Comparisons against
  another decimal or an integer use the exact value. Literal zero remains eligible.
  If `Graph::has_decimal_needing_exact_comparison()` finds any uncached valid
  integer or decimal, numeric FILTER pushdown is disabled across that graph.
  The verdict follows forks, UPDATE and transactions. The optional value join
  can still use rounded images to find candidates because FILTER rechecks them.

- **`SELECT *`** never exposes blank-node "variables" (`_:x` in a pattern is an existential var).
- **Non-deterministic builtins** (`sq-98w7z.1`) — `NOW()` is **query-constant** per SPARQL 1.1
  §17.4.5.1: every evaluation within one execution (across rows, parallel workers, `EXISTS`
  re-entry, sub-selects) returns the same `xsd:dateTime`, pinned at execution start and re-sampled
  by the next execution (each UPDATE operation's WHERE is its own execution; second granularity).
  `RAND()` stays fresh per call, drawn from a per-thread splitmix64 PRNG seeded once from OS
  entropy — NOT cryptographic (SPARQL imposes no such requirement); don't derive secrets from it.
  `UUID()`/`STRUUID()`/no-arg `BNODE()` are likewise fresh per call — the engine never memoises a
  non-deterministic builtin (the allow/deny policy is spelled out in `eval_function_inner`).
  Two consecutive calls to `BNODE("x")` share a blank node within
  each solution. Duplicate rows and separate `GRAPH ?g` evaluations get distinct
  blank nodes. Both forms of `BNODE` avoid blank nodes in the active dataset.
  `REGEX()`/`REPLACE()` memoise the compiled `(pattern, flags)` per thread (capped at 64 entries),
  so a constant-pattern FILTER compiles once instead of per row; an invalid pattern/flag is still a
  per-row type error — the failure outcome is memoised, the semantics are unchanged.
- **`REGEX` and `REPLACE` take XPath's regular expressions**, rewritten for the `regex` crate by
  `sparq_substrate::xpath_regex`. `[a-z-[aeiou]]` takes the vowels away, `\s` is one of four
  characters (no no-break space), a dot matches `\n` and `\r` only with the flag `s`, the flag `x`
  removes white space outside `[…]` and `#` starts no comment. In a replacement, `$1` to `$N` are
  groups, `$0` is the match, and `\$` and `\\` are the two characters. Any other `$` or `\` is an error, also `${1}`. The rest differs from XPath:
  - `\w` includes `_`, and no symbols such as `+`. `REPLACE` accepts a pattern that matches the
    empty string. Both are as in Oxigraph.
  - Extra syntax of the `regex` crate works where XPath has none, such as `\b`, `\x41` and `(?i)`.
  - Back-references (`\1`) and blocks (`\p{IsGreek}`) are errors.
  - Inside `[…]`, the flag `i` also applies to `\p{Lu}`. With the flag `m`, `^` also matches after
    a line feed at the end of the text.
- **`update` vs `update_in_place` vs `update_in_place_atomic`** — `update` returns a fresh `Graph`
  (input borrowed, untouched, atomic by construction); `update_in_place(&mut g, …)` mutates via the
  delta overlay (call `Graph::compact` periodically) but is NON-atomic on error; `update_in_place_atomic`
  forks-and-seals so an in-place mutation is all-or-nothing.
- <a id="load"></a>**`LOAD`** reads nothing without permission. For `file://`, set the base directory:
  `with_load_base(path, || update(...))`. For `http://` and `https://`, build with the feature
  `load-http` (not in the default set, not on wasm) and name the hosts:

  ```rust,ignore
  use sparq_engine::{update_in_place, with_load_http, LoadHttp};
  let policy = LoadHttp::new(true, ["data.example.org".to_string()]); // these hosts, and no others
  with_load_http(policy, || update_in_place(&mut g, "LOAD <https://data.example.org/people.ttl>"))?;
  ```

  - A TriG, N-Quads or JSON-LD document can have named graphs. `LOAD <doc>` adds each to the graph of
    the same name (one that a blank node names gets a new name). `LOAD <doc> INTO GRAPH <g>` is an
    error for such a document, also if its default graph is empty.
  - The entries and address checks are those of `SERVICE` below, for redirects too, but permission
    for one is none for the other. With `false` instead of `true`, every other host with a public
    address is allowed too.
  - An update reads all its documents before its first operation, each one once. If one can't be read,
    nothing changes, unless the operation is `LOAD SILENT`, which then loads nothing.
  - `max_bytes` (64 MiB) and `timeout` (30 seconds, or less with the deadline of the `QueryBudget`)
    hold for all documents of an update together. The loaded triples count for `max_rows` and
    `max_bytes` of the budget.
  - `Content-Type` decides the format, then the extension, and otherwise it is Turtle. RDF/XML and
    JSON-LD need the features `rdfxml` and `jsonld` of `sparq-core`.
  - If updates run one at a time, read before it is their turn: `policy.read_documents(sparql,
    &budget)?` gives `Some(documents)`, or `None` if the update names none, and
    `with_loaded_documents(&documents, || update_in_place(...))` fetches nothing.
- **SPARQL `SERVICE` federation** is the non-default `service` cargo feature (pulls `ureq`; off on
  wasm). Internally the SERVICE client (HTTP transport, SPARQL-Results JSON/XML parse, bound-join
  batching, SSRF egress policy) is housed in the `sparq-engine-service` sub-crate (published only to satisfy `sparq-engine`'s
  crates.io dependency closure; not a supported front door; sq-6vshe.4, seam A2 of the facade split) and re-exported through the facade — the
  `service` feature name and the `sparq_engine::with_service_egress_allow` / `…egress_policy` /
  `…SERVICE_EGRESS_REFUSED_MARKER` / `…allowlist_entry_permits` paths below are unchanged and remain
  the supported surface. The XML results reader matches elements by namespace as well as name: an
  element in another namespace (or with an undeclared prefix) is ignored, and a response with no
  `xmlns` at all is still read as results XML.
  When enabled, outbound `SERVICE` fetches go through a **default-deny SSRF egress filter**:
  an endpoint that resolves to a loopback / RFC1918 / link-local (incl. the `169.254.169.254`
  cloud-metadata IP) / unique-local / unspecified address is refused (checked on the *resolved* IP,
  so DNS rebinding can't bypass it; `sparq_engine::is_forbidden_ip(ip)` is that classifier;
  it refuses every non-global range, incl. multicast, documentation, CGNAT and NAT64, and judges
  IPv4-mapped and 6to4 addresses by their embedded IPv4). To federate to a trusted internal endpoint, allowlist its host
  for the scope: `with_service_egress_allow([host.to_string()], || query(&g, q))`. Public endpoints
  need no opt-in. An allowlist entry may be **host-level** (`127.0.0.1` — every port) or
  **port-scoped** (`127.0.0.1:8053`, `[::1]:8053`, `.example.org:443` — that host on THAT port ONLY,
  rejecting every other port) (`sq-a7jw4`): a port-scoped entry is strictly NARROWER, so an
  in-process loopback harness can permit exactly `127.0.0.1:<ephemeral>` without re-opening the whole
  loopback host. The port checked is the authority's port (its explicit `:port` or the scheme default),
  which is exactly the dialled port — so port-scoping applies to the connect target and the resolved
  IP is still re-vetted (no wildcard port; tightens, never loosens). Every egress-refusal error string
  carries the stable
  `sparq_engine::SERVICE_EGRESS_REFUSED_MARKER` substring (`sq-iu0c`), so a network-exposed host can
  `contains()`-classify a blocked `SERVICE` as an authorization-policy refusal (e.g. HTTP `403`)
  rather than a server fault — `sparq-server` does exactly this.
- **`SERVICE` bind-join (`VALUES` pushdown)** — when a `SERVICE` sub-query is the right side of a
  join (or `OPTIONAL`) whose join variables are already bound by the left side, sparq pushes a
  *block* of those bindings into the remote query as a `VALUES` clause (the brTPF/FedX "bound join")
  instead of fetching the whole remote relation and joining locally. For a selective join this slashes
  the rows the endpoint returns and the data transferred. It is **on by default** — a
  correctness-preserving optimisation of the existing `SERVICE` path (the answer is identical to the
  unbound-then-local-join path; `SILENT`, `OPTIONAL`/left-join, multi-var and empty-binding edge cases
  are all preserved) — and **falls back to the verbatim forward** when it can't apply (no bound join
  var, a join key bound to a blank node). The only tuning knob is the block
  size (distinct binding tuples per remote request): **opt-in** via
  `with_service_bound_join_block_size(n, || query(&g, q))` or the `SPARQ_SERVICE_BIND_BLOCK` env var
  (default ~50). The knob never changes results — only the remote-request count vs per-request size.
- **`SERVICE ?ep` variable endpoint** (`sq-d4p`) — a `SERVICE ?ep { P }` whose endpoint variable is
  bound by the surrounding query is evaluated per SPARQL 1.1: the bind-join path partitions the
  already-bound left rows by their `?ep` value and dispatches one bind-join **per distinct endpoint
  IRI**, tagging each remote row with `?ep = <that endpoint>` so the surrounding join re-attaches it
  to exactly the left rows that named that endpoint. A left row whose `?ep` is unbound or not an IRI
  names no valid endpoint and contributes no federated answer. A **top-level** `SERVICE ?ep` with
  nothing to bind it still errors (or, under `SILENT`, yields the join identity). (No new public API —
  this is a behavioural addition on the `service` feature.)
- **Per-query `SERVICE ?ep` remote-request cap** (`sq-b93pv`) — a `SERVICE ?ep` whose endpoint
  variable binds to **many distinct endpoint IRIs** fans out into one remote dispatch per distinct
  endpoint, so a hostile / high-cardinality `?ep` can amplify one client query into a burst of
  outbound calls (the amplification the per-host egress allowlist does not bound). The **opt-in**
  `with_service_remote_request_cap(n, || query(&g, q))` (or the `SPARQ_SERVICE_REMOTE_CAP` env var)
  caps the number of distinct endpoints one `SERVICE ?ep` evaluation may dial; exceeding it is a
  typed refusal **enforced PRE-HTTP** (at eval time, before any socket opens — a true pre-dispatch
  bound, not a post-hoc cancellation) carrying the stable `sparq_engine::SERVICE_REMOTE_CAP_MARKER`
  substring (so a server can classify it like the egress marker). It is **not** swallowed by
  `SILENT` (a resource-policy refusal, not an unreachable endpoint — the same stance the query
  budget takes). **Default is uncapped**, so a concrete-IRI `SERVICE <…>` and a normal-cardinality
  `SERVICE ?ep` are unchanged.
- **Per-query `SERVICE` timeout** (`sq-d4p`) — the SERVICE HTTP transport's socket timeout is now
  bounded by the active `QueryBudget` deadline (it caps at `min(remaining-until-deadline, default)`
  with a small non-zero floor), so a `SERVICE` fetch under a tight `deadline` no longer blocks for the
  full default on an unresponsive endpoint.
- **Streaming / bounded `SERVICE` result consumption** (`sq-my8wd.4` / `sq-my8wd.5`) — remote
  SPARQL-Results bodies (JSON and XML) are parsed INCREMENTALLY: each solution row is interned to
  compact id-level bindings as it is parsed and the owned terms are dropped, so the engine never
  holds a whole-document JSON DOM or a term-level copy of the remote relation. Peak memory per
  `SERVICE` response is dominated by the id-level relation the join itself needs — a
  large/adversarial remote result can no longer amplify to a large multiple of its wire size.
  Behaviour-neutral by test: a frozen DOM-reference oracle pins identical rows, multiplicity, ORDER
  and errors (the `sparq-engine-service` crate's `service.rs` `streaming_equivalence` tests).
  **Reader-seam transport** (`sq-my8wd.5`): the `sparq-engine-service` crate's `ReaderTransport`
  trait extends the `Transport` seam so the HTTP body is NEVER buffered into a full `String` —
  `HttpTransport` implements it by returning the ureq response body reader directly. The
  `TransportAsReader<'t, T>` adapter wraps any `Transport` implementation as a `ReaderTransport`
  (useful for test mocks). The `eval_remote_into_read` function is the reader-seam entry point —
  it is used internally by the engine's `exec/dispatch.rs` SERVICE evaluator. These three items
  (`ReaderTransport`, `TransportAsReader`, `eval_remote_into_read`) live in
  `sparq_engine_service::service` and are not re-exported through the `sparq-engine` facade (they
  are implementation-internal); test transports continue to implement `Transport` and are wrapped
  via `TransportAsReader` so the streaming path is exercised without rewriting every canned mock.
- **`SERVICE` evaluation is W3C-conformance-tested end-to-end** (`sq-ddpgx`, epic sq-my8wd) — the
  W3C SPARQL 1.1 `sparql11/service` evaluation suite runs against the engine's REAL `ureq` transport
  through an in-process **loopback** harness: each `qt:serviceData` block is served by a real
  `sparq_server::serve` endpoint on an ephemeral `127.0.0.1:0` port (the well-known endpoint IRIs are
  rewritten to the bound URLs), so the whole federated path — HTTP, content negotiation,
  SPARQL-Results parsing, the bind-join over the wire — is exercised, not a mock. It is the
  `sparq-conformance` crate's opt-in **`service`** feature (a ratcheted floor in the central scoreboard;
  `SILENT`-swallow vs non-`SILENT`-propagate against a closed port is pinned directly). Honest scope: a
  variable `SERVICE ?ep` and a nested non-`SILENT` `SERVICE` are documented divergences (the loopback
  fixture serves a plain graph with onward federation disabled), tracked-not-asserted under sq-my8wd.
- **Window functions + custom aggregate registry** are the non-default `window-functions` cargo
  feature. **Window functions are a NON-STANDARD extension** — there is no W3C-REC SPARQL `OVER`
  syntax. sparq exposes them as a programmatic pass over a `QueryResult` (the SQL:2003 model
  Stardog/AnzoGraph expose), `ROW_NUMBER`/`RANK`/`DENSE_RANK`, the offset/positional
  `LAG`/`LEAD`/`NTILE` (sq-hqhc), + a windowed aggregate over the whole partition or an explicit
  `ROWS`/`RANGE` frame (sq-imj8),
  AND as an inline `OVER(…)` query syntax via the dedicated `query_over` entry point (a *source rewrite*
  in front of the engine — it does NOT change the vendored parser, so the standard `query`/`ask`/… surface
  stays exactly SPARQL 1.1 and conformance is unaffected; `OVER` is a parse error everywhere except
  `query_over`). The inline syntax covers the three ranking functions, the windowed aggregates
  `COUNT`/`SUM`/`AVG`/`MIN`/`MAX` with `PARTITION BY`/`ORDER BY` and `ROWS`/`RANGE` frames (sq-imj8), the
  offset/positional `LAG`/`LEAD`/`NTILE` and a reusable named `WINDOW w AS (…)` clause (sq-hqhc);
  `DISTINCT`/computed-expression function arguments, numeric `RANGE` offsets and a computed-expression
  `PARTITION BY` are inline-deferred (use the programmatic API). The custom-aggregate side DOES ride real SPARQL `GROUP BY` (a declared aggregate
  IRI is part of the SPARQL 1.1 extension grammar). When the feature is off, zero window/aggregate-registry
  code compiles and the default build is byte-identical (no new dependencies). See the recipes above.
- **Parameterized prepared queries (SPARQL-injection mitigation)** are the non-default `params`
  cargo feature (bead `sq-rp3um`, #901). When you build a query/update from untrusted input, do NOT
  concatenate it into the string — parse a *template* once and `bind` typed values. Binding is a
  pure algebra rewrite (`Variable` -> term node), so a hostile value is matched as DATA and can
  never inject syntax. Covers SELECT/ASK/CONSTRUCT/DESCRIBE + UPDATE; `bind` is **fail-closed**.

  ```rust
  // Cargo.toml: sparq-engine = { version = "0.1", features = ["params"] }
  use sparq_engine::{params::value, query_prepared, update_prepared, PreparedQuery, PreparedUpdate};
  // A hostile literal: under string concat this would break out and inject an UPDATE.
  let hostile = r#"Bob" } INSERT DATA { <http://ex/evil> <http://ex/p> <http://ex/o> } #"#;
  let pq = PreparedQuery::parse("SELECT ?s WHERE { ?s <http://ex/name> ?nameVal }")?
      .bind("nameVal", value::string(hostile))?;  // carried as one literal — matches nothing
  let _ = query_prepared(&graph, &pq)?;
  // Bind an IRI into a subject/predicate slot (the IRI constructor validates it):
  let pq = PreparedQuery::parse("SELECT ?o WHERE { ?who <http://ex/name> ?o }")?
      .bind("who", value::iri("http://ex/alice")?)?;
  let _ = query_prepared(&graph, &pq)?;
  // UPDATE templates bind the same way (DELETE/INSERT/WHERE):
  let pu = PreparedUpdate::parse("INSERT { <http://ex/x> <http://ex/note> ?n } WHERE { }")?
      .bind("n", value::string(hostile))?;        // exactly one op — no injected DROP/INSERT
  let _g2 = update_prepared(&graph, &pu)?;
  # Ok::<(), String>(())
  ```
- **Scalar expression programs** are opt-in. Add `features = ["scalar-program"]` to the
  `sparq-engine` dependency to compile eligible FILTER and BIND expressions once per
  operator. Calls to `query` and prepared queries use the same API. The program preserves
  short-circuit evaluation, RDF terms and unbound cells. It runs after any vectorized
  FILTER attempt. Empty and single-row inputs, strict numeric or temporal capacity
  checks, arithmetic comparisons, expressions needing too many temporary slots and
  some lazy builtin arguments use the tree evaluator. The feature is off by default.
- **Vectorized columnar primitives** are the non-default `vectorized` cargo feature (M4 plan, bead
  `sq-hvfe`): the `chunk` module's `DataChunk` (a column-major, vector-at-a-time id-level batch),
  a **decode kernel** (`DataChunk::decode_numeric_column` → a contiguous `Vec<f64>` value column,
  `f64::NAN` sentinel for a non-numeric cell, with a gather-free fast path for an all-inline-integer
  column — the SIMD enabler, M4 Phase 2 `sq-pntvh.2`), a numeric FILTER comparison kernel
  (`DataChunk::select_numeric` → a `SelVec`), a **compare-over-decoded-column** kernel
  (`DataChunk::select_decoded`, the contiguous-memory, auto-vectorisable compare that consumes the
  decode kernel's output — M4 Phase 3 `sq-pntvh.3`), and a selection/gather kernel
  (`DataChunk::apply_selection`). When off, zero columnar code compiles and the default native + wasm
  builds are byte-identical (no new dependencies; no `unsafe`).
  Decoding validates uncached integers and decimals without filling the cache.
  `select_decoded` compares only the rounded `f64` images, so a positive decimal
  can tie with zero. Use `chunk.select_numeric(&graph, column, VecCmp::Gt(0.0))`
  to resolve ties against the original IDs. For integer and decimal cells,
  `select_numeric` uses the exact integer value of an integral `f64` threshold,
  even when its shortest spelling changes the last digits. Fractional thresholds
  normally use the shortest decimal spelling, so `VecCmp::Eq(0.1)` matches the
  decimal `0.1`. If `sparq_core::decimal_needs_exact_comparison` flags the
  spelling for excess precision or a subnormal value, the kernel uses the
  exact `f64` value.
  For example, `VecCmp::Eq(1_700_000_000.0 + 1.0 / 256.0)` matches the
  decimal `1700000000.00390625`.
  **`query`/`query_json`/etc. return identical results whether the feature is on or off** — the same
  bindings/rows in the same order (byte-identical for the serialising entry points such as
  `query_json`; `query` returns a structured result, so the equality is over its rows, not bytes).
  It is a perf optimisation, never a semantics change. The first evaluator wiring landed in Phase 3
  (`sq-pntvh.3`): a **columnar residual-FILTER seam** inside `apply_filter` (Seam A) that, for an
  eligible single sargable-numeric residual `?v OP const`, decodes the column once and runs the
  **hybrid tri-mask** (`src/chunk_select.rs`, bead `sq-y5ew5`): each lane is classified Confident
  (finite f64, `v != c` — f64 verdict is unambiguous by the monotone-rounding lemma), Tie (`v == c`
  as f64), or Unknown (NaN sentinel for non-numeric / unbound / local-vocab ids). Tie + Unknown lanes
  are **delegated** to the full scalar `eval_expr` predicate (which handles the exact-lexical recheck
  for ties); confident-passes and delegated-passes are merged in ascending order. This is provably
  byte-identical by construction (design record §3). The seam **declines** entirely to the row path
  for temporal or non-sargable filters, batches below `VEC_MIN_BATCH`, and is **disabled whenever the
  `zk` trace is armed** so the row path records the complete FILTER obligation set. The M4 wiring
  roadmap + coexistence model is `research/vector-at-a-time-m4.md` (epic `sq-pntvh`); its acceptance
  gate landed first (Phase 1, `sq-pntvh.1`): the differential BYTE-IDENTITY harness
  `crates/sparq-engine/tests/differentials/vectorized_byte_identity.rs` (the columnar kernel's serialised survivors
  are byte-identical to the row `FILTER` operator over the *same batch*, order-exact — a Phase-1
  finding: cross-query byte-identity is unsound because a sargable filter re-plans the scan, so the
  invariant is operator-level not full-query), the seam-level differential in
  `crates/sparq-engine/src/exec/columnar_filter_seam.rs`, plus the native FILTER/aggregate
  baseline bench `crates/sparq-engine/examples/bench_vectorized.rs` (`metric_us`, registered
  `vectorized-eval-micro`, `featured = false`) later phases measure their speedup against.
  **Phase 5 (`sq-pntvh.5`) adds the shared dispatcher seam** (`src/vec_dispatch.rs`): a single module
  that owns the I1–I5 decline hierarchy and the I5 probe counters shared by every current and future
  seam. `VEC_MIN_BATCH` (256) is the minimum batch size below which the scalar path is cheaper;
  `VEC_MORSEL` (2048) is the decode-buffer size for morsel-by-morsel `apply_filter` execution — each
  morsel extracts only the one filter column (O(rows × 1), not a full-width transpose). The decline
  hierarchy (in order): I2 = ZK-trace armed (scalar records the full obligation set); I3 = budget
  armed (fallback rule — the debit schedule is not uniform-per-row); operator shape check (only a
  simple sargable `?v OP const` numeric comparison, finite constant); `VEC_MIN_BATCH` batch-size gate.
  The aggregate seam (Seam B, `group_aggregate` → `columnar_aggregate`) is also wired through the
  same I2/I3/`VEC_MIN_BATCH` checks. **I5 probe counters (test-facing / unstable)**:
  `reset_stats()` / `stats_snapshot()` / `VecStats` let acceptance tests assert the seams are
  non-vacuous (`chunks_built >= 1` for an eligible operator, `rows_delegated > 0` when tie/unknown
  lanes exist). Thread-local counters are used (not global atomics) so parallel test threads don't
  interfere. The counters are **not semver-stable** — external callers must not build stable logic on
  them; they exist only for the acceptance gate in `tests/differentials/vectorized_byte_identity.rs`
  (T1–T4) and `tests/differentials/chunk_select_tri_mask.rs` (sq-y5ew5 T1–T5).
- **Sideways information passing (SIP) — correlated graph-pattern join** is a DEFAULT-ON,
  semantics-preserving optimisation (bead `sq-7d3dj.30.3`; research/sp2bench-complex-shape-deficit.md
  §2.2). When a `Join(A, B)` is evaluated and the already-evaluated side `A` is **small** (≤ 64 rows),
  the executor evaluates the big child `B` **correlated** on A's bindings instead of cold: for each
  distinct binding of A's variables that are **certainly bound** in `B` and bound to an **IRI** in `A`,
  that IRI is substituted as a constant into `B`'s patterns — pushing *into UNION branches, BGP scans,
  property paths and filters* — so a scan seeds from the constant rather than running blind. Results are
  recombined preserving **multiplicity** (bag semantics). It is **conservative**: it fires only for
  IRI-valued correlation variables that are certain in `B` (never a variable that a solution may leave
  unbound — e.g. inside an OPTIONAL right side, or MINUS, or a projecting sub-`SELECT`), and any
  scope/threshold failure falls back to the **cold** evaluation bit-for-bit. The answer is identical
  either way (proven on-vs-off by `tests/sip_join.rs`, incl. an anti-vacuity trace assertion that the
  correlated child actually collapsed). SP2Bench q08/q12b: the 1-row `?erdoes` side seeds the Union's
  `?document dc:creator ?erdoes` scan instead of a whole-corpus creator self-join. Payoff on complex-shape
  workloads is a measurable hypothesis for the canonical perf host, not a baked-in number.
- **Correlated (theta) anti-join for `OPTIONAL … FILTER(!bound)`** is a DEFAULT-ON,
  semantics-preserving optimisation (bead `sq-7d3dj.30.9`, SP2Bench q06). The negation idiom
  `Filter(!bound(?nb), LeftJoin(A, B, F))` — where `?nb` is **certain** in `B` and **absent** from `A` —
  is exactly an anti-join: a left row survives iff **no** `b ∈ B` is compatible with it **and** makes the
  OPTIONAL condition `F` effectively **true**. The default-off `algebra-rewrite` pass turns the simpler
  `F = None` case into `Minus`, but declines when `F` references **outer** variables (q06's
  `?author = ?author2 && ?yr2 < ?yr`), so the cold `left_outer_join` scans the whole corpus. This
  eval-time path instead splits `F` into var-to-var **correlation** conjuncts `?outer θ ?inner` (with
  `?inner` certain in `B`) and a residual theta (`?yr2 < ?yr`), and picks between two strategies. The
  correlation relation `θ` may be value `=`, `sameTerm`, or a single-variable `?a IN (?b)` membership
  (which desugars to `?a = ?b`); a constant / multi-element `IN` list stays in the residual (`sq-3cmr4`).
  **Large** correlation cardinality → a **hash anti-join**: evaluate `B` **once**, partition it by the
  `?inner` id, then probe each left row's bucket — one `B` scan, O(|A|+|B|) (SP2Bench q06's win); for a
  **very large** anchor side the per-left-row probe is **fanned out over cores** with rayon under the
  `parallel` feature, and only the boolean verdicts are parallelised so the result stays byte-identical
  to the serial probe (`sq-f1emb`). **Small** cardinality → **SIP-seed**: seed the outer correlation term
  sideways into `B` so each distinct correlation evaluates a tiny `B'`. Either way the residual theta is
  re-checked verbatim per candidate with full 3-valued semantics (a **type error ⇒ no match**, so the
  outer row **survives** — never spuriously eliminated). The relation `θ` is **load-bearing**: value `=`,
  `sameTerm` and id-equality differ on value-equal id-distinct literals (`"1"` vs `"01"`). Id-hashing is
  exact for a value-`=` correlation only on **IRI and blank-node** keys (for both, SPARQL `=` coincides
  with term identity — per SPARQL 1.1 §17.4.1.7 RDFterm-equal, `=` on two distinct non-literal terms
  returns **false**, a type error arising only when both arguments are literals, and false and error alike
  mean **no match**, which an id non-match reproduces); a **literal**-valued `=` correlation (the
  `sq-lr2ii` value-equality class) routes through a **value-correct** scan that re-checks with SPARQL `=`.
  For **`sameTerm`**, small sets of blank node or literal keys seed flat, acyclic basic graph patterns
  directly by term ID. For example, `"1"^^xsd:integer` and `"01"^^xsd:integer` seed separate scans.
  This keeps stored blank nodes distinct from blank node labels in the query. If binding the
  key disconnects the pattern, each component finishes its joins before the Cartesian product.
  With `max_rows` or `max_bytes`, these keys can still seed a single triple pattern. Joins keep
  their original plan because a different order can produce larger intermediate results.
  Cyclic patterns keep Leapfrog Triejoin. Triple-term patterns, subqueries with `LIMIT` and
  conditions that call registered extensions keep the unseeded scan for these keys. If
  multiple correlations constrain the same inner variable and the condition calls an
  extension, the optimizer keeps the original `OPTIONAL` to preserve callback order.
  Supported unary XSD constructors run before extension lookup and allow both strategies.
  The optimizer preserves the original `OPTIONAL` for captured bindings,
  active `strict_numeric_capacity`, `temporal_year_range` or `canonical_answers`, and conditions
  containing `EXISTS`, volatile builtins, unknown functions or unsupported cast arities. The same applies
  when a builtin is unavailable in the current build or the `zk` recorder is active.
  Each surviving row is emitted **once**
  (multiplicity preserved), and any shape/scope miss (e.g. `?nb` also bound on the left, or no seedable
  correlation) **declines** to the identical prior plan. Proven on-vs-off by `tests/theta_antijoin.rs`
  (type-error-survives, literal value-equality, blank-node, large-cardinality hash, `sameTerm`/`IN`
  correlation + a `=`-vs-`sameTerm` divergence witness, a `PAR_THRESHOLD`-crossing parallel probe, and a
  randomised differential rotating all three relations across both strategies); toggle/stats behind
  `theta_antijoin_testing`. When the condition has no correlation to seed from (SP2Bench **q07**'s
  nested levels), the engine sees that from the variable sets, evaluates the left side once and runs
  the ordinary `OPTIONAL` on it. An empty left side gives an empty answer without evaluating the right
  side (`tests/antijoin_static_decline_differential.rs`). The `antijoin-static-decline` feature that
  used to gate this check is kept for existing manifests and has no effect.
- **Id-level term-identity FILTER fast path** is the non-default `id-filter-fastpath` cargo feature
  (bead `sq-7d3dj.30.11`). Compiled `=` and `!=` filters can compare IRIs and blank nodes
  by ID. Subject and predicate positions qualify. A possible literal or triple term
  binding in any branch rules out this shortcut. Equal bound IDs can also short-circuit
  equality for literals, with exceptions such as NaN. Distinct IDs of possible literals
  still go through value comparison, including numeric promotion.
  **Predicate-range widening (`sq-1ivw7`)** also admits object variables of constant predicates
  when the current snapshot contains only IRI and blank node objects for that predicate.
  A basic graph pattern without residual filters skips classification, including under ASK.
  A FILTER outside a GRAPH block cannot use the outer graph's predicate ranges to classify
  objects bound inside the block. A FILTER inside the block uses that graph's own ranges.
  **Opt-in comparison limits.** The ID comparison resolves IRI constants in the graph dictionary.
  An IRI bound only in the query-local vocabulary, such as a graph name, can therefore
  fail to match the same IRI in a filter. RDF 1.2 triple terms compare their objects
  by value, so `1` and `1.0` compare equal there.
  **Snapshot soundness:** a prepared query in sparq is parse-only (`PreparedQuery` carries
  algebra, no plan); each evaluation borrows an immutable `&Graph` snapshot (a server request pins a
  generation), so the check is re-run against the LIVE graph every eval — an UPDATE inserting a
  literal object publishes a new snapshot the next query re-checks; the verdict never outlives its
  snapshot (there is no plan/inference cache across snapshots; the result cache is keyed by
  `(query, version, resolved EBV and EXISTS semantics)`). The same snapshot-aware column set is now also installed at the FUSED
  conjunctive residual-FILTER sites (`eval_flat_conjunctive`, `eval_bgp_binary_capped`), drain-safe
  via `with_idfast_nonlit_cols` (the set drains on the first consuming `apply_filter`, so a nested
  EXISTS on a different `Bindings` layout sees the empty default). A differential test witnesses the
  q08 shape now compiles `?a = ?b` to `IdEqNonLit` (fires), an update-then-requery flips the credit,
  and the end-to-end answer is an independent recompute.
- **DISTINCT-projection loose (skip) index scan** is a DEFAULT-ON, semantics-preserving optimisation
  (bead `sq-7d3dj.30.4`; research/sp2bench-complex-shape-deficit.md §2.3). For `SELECT DISTINCT ?p`
  over a BGP / **UNION** of BGPs where `?p` is the **single** projected variable, the executor
  enumerates the DISTINCT `?p` values **directly** from an existing permutation sorted by `?p` — a
  loose/skip scan that gallops (binary-search) past each value's block — instead of materialising every
  full-width join row and de-duplicating post-hoc. It is the general form of qlever's "pattern trick"
  over sparq's six permutations, and builds **NO new index**. Two branch shapes are enumerated: a single
  BGP triple (every distinct `?p` is a solution) and an **anchor + probe** pair joined on one variable.
  For the anchor+probe branch the executor picks between two equivalent semi-join strategies by anchor
  cardinality (bead `sq-7d3dj.30.10`): a **small** anchor uses the per-member *pattern trick* (bind the
  join column to each anchor member, skip-enumerate its few `?p`, stopping once the `?p` universe is
  covered); a **large** anchor uses a per-`?p`-block existence scan whose `[P, J]`-ordered block is first
  **clipped to the anchor's id window** and then intersected by galloping the **shorter** of block/anchor
  (an O(1) id-range-disjointness fast reject still precedes it). The **sorted anchor set is cached across
  UNION branches** (q09's two branches share one anchor, built once). A **global already-seen `?p` set**
  makes later branches near-free. It is **conservative**: it fires only for that exact single-variable
  DISTINCT shape and only when a built permutation exposes the required column order (the compact/wasm
  index {SPO, POS, OSP} lacks PSO, so a subject-side probe declines there); every other shape — REDUCED,
  multi-variable projections, filters, three-pattern branches, `?p` used as the join variable, a pattern
  with a variable repeated across S/P/O (`?x ?p ?x`), and any pattern embedding an RDF 1.2 quoted-triple
  term (`<<?s ?p "o">> …`, decomposed by the general BGP planner) — falls back to the full
  materialise-then-dedup path **bit-for-bit** (never erroring). The answer is DISTINCT-set identical
  either way (proven on-vs-off by `tests/distinct_pushdown.rs`, incl. a q09-shaped anti-vacuity assertion
  that the scanned rows collapse to a small fraction of the full join). SP2Bench q09: the 2-branch
  `DISTINCT ?predicate` over persons answers a handful of predicates without materialising the ~77 k-row
  join. Payoff on the canonical perf host is a measurable hypothesis, not a baked-in number.
- **Bounded string ordering** keeps input order for ties in both directions.
  On native parallel builds a single `?s <urn:p> ?value` pattern with
  `ORDER BY ?value` or `ORDER BY DESC(?value)` and a small LIMIT plus OFFSET
  can select directly from a large raw PSO range. A complete plain-string
  scan can record [block bounds](../data-formats/SKILL.md#plain-string-object-scans)
  for later scans. Inconclusive blocks still use full lexical comparisons.
  Mixed objects use general selection. Row and byte limits count the retained
  prefix, including OFFSET, at the width of the subject and object.
- **Grouping a single triple pattern** can fold the index range directly on native
  builds without `vectorized`. Row limits count groups. Byte limits also account for
  the output width, group states, lookup table and computed terms.
- **ASK / LIMIT first-solutions early exit through joins** is a DEFAULT-ON, semantics-preserving
  optimisation (bead `sq-7d3dj.30.8`; research/sp2bench-complex-shape-deficit.md §5). `ASK` is
  evaluated under an implicit `LIMIT 1`, and any `LIMIT k` (no ORDER BY / DISTINCT / aggregation
  above it) can stop early for several join shapes. For a standalone cyclic basic graph
  pattern such as `ASK { ?x <urn:p> ?y . ?y <urn:p> ?z . ?z <urn:p> ?x }`, Leapfrog
  Triejoin builds the input tries and stops at the first complete solution. A top-level
  LIMIT with a plain projection counts OFFSET rows toward the prefix. The engine checks
  the prefix at its full width before slicing and projection. A cyclic pattern under
  another operator, in a subquery, with FILTERs or with triple terms keeps its ordinary
  plan. The same applies when recording a trace. An acyclic BGP with optional FILTERs
  is driven in growing **seed-scan blocks** (1024 → 64 k → rest) through the same greedy
  binary join chain, counting a row toward the cap only after **every** residual FILTER has passed
  (a first candidate eliminated by a late FILTER never fires the exit); `UNION` evaluates its left
  branch first and skips the right when the cap is already met. `OPTIONAL` caps its left side
  because every left row survives. For small left results it can seed the right side once per
  distinct group of shared IRI bindings using the SIP rules above. For a final slice the
  join can stop within a group of repeated keys. A left row survives
  unmatched only after all candidates fail compatibility or the OPTIONAL condition.
  An unconditional single-pattern scan can also stop early when the seed covers every shared
  variable. Small ranges that fit the budget are scanned once in full. If seeding would
  leave a join disconnected from other scans, OPTIONAL keeps the original right plan to
  avoid a premature Cartesian product. With a row or byte limit, OPTIONAL only considers
  seeding a plain BGP of three or more patterns if each pattern mentions a left variable.
  It also keeps the original plan for chains of that size that remain connected after
  seeding. Changing the starting scan could otherwise expand a large intermediate before
  a selective join.
  The engine checks the full left block against working-set limits before trimming it.
  Captured EXISTS bindings, strict numeric capacity and temporal year limits keep the
  ordinary right evaluation and join. So do OPTIONAL conditions and enclosing BINDs
  that could raise a query error on a later match, including EXISTS and extension calls.
  SIP skips substitution when a nested FILTER uses a builtin disabled in this build.
  `Join(A, B)` probes with a capped `A` through SIP and falls back when the probe misses.
  An OPTIONAL inside that probe keeps the full left block and all its matches because
  the enclosing join can reject earlier solutions.
  ASK can drop `ORDER BY` and `DISTINCT` along the top modifier chain. It keeps them below
  a slice because `DISTINCT` under `OFFSET` changes the visible count. It preserves aggregation
  and HAVING because an empty-group aggregate can still yield a solution.
  The recursive capped evaluator declines cyclic BGPs, triple-term decompositions, MINUS, GRAPH and bare
  FILTERs over non-conjunctive groups. It does not cap a property path directly. On the right
  of OPTIONAL, SIP can seed a non-nullable path such as `?s :p+ ?x` from a shared IRI `?s`.
  It declines that substitution for `?s :p* ?x` because the path admits a zero-length match.
  An active proof trace disables capping.
  A conjunctive ASK whose answer is `false` still sweeps the whole seed. The tests in
  `tests/ask_early_exit.rs` compare ASK and LIMIT against full evaluation and check that
  eligible queries can finish within a row budget that the full evaluation exceeds.
- **Exact-bitmap semi-join reducer** is the non-default `semijoin-bitmap` cargo feature (M4 plan,
  survey §A3, bead `sq-gr8mb`; CIDR'26 "Not Yannakakis"). When a binary BGP join scans the next
  pattern, the executor first builds a membership filter over the already-materialised side's
  connecting-variable ids — a flat **bitmap** over the dense `u32` ids (the dictionary assigns dense
  ids, so the bitmap is a perfect-hash, zero-false-positive membership test) or an exact **hash set**
  when the keys are sparse+huge — and passes it to the scan, which DROPS a row whose join key cannot
  match **before** that row enters the join. This is a transparent PERFORMANCE optimisation: the
  filter is membership-exact, so it removes only rows the join would have dropped anyway and the
  RESULT is byte-identical to the feature-off path — `query`/`query_json`/etc. return the SAME answers
  whether it is on or off (proven by the on-vs-off equivalence suite `tests/differentials/semijoin_differential.rs`);
  only fewer rows are scanned. Its payoff on star/snowflake workloads is a measurable hypothesis for
  the canonical perf host. With the feature off, the binary join prefilter is absent. Native
  DISTINCT scans also use the same exact membership structure for sorted anchor IDs,
  independently of this feature.
- **Yannakakis full-semijoin prepass** is the non-default `yannakakis` cargo feature (survey §A4, bead
  `sq-5zf8i`; arxiv 2504.03279 + research/optimization-techniques.md §1.1/§2(a2)) — the complementary
  bottom-up reducer to `semijoin-bitmap` (which it IMPLIES, reusing the same exact `KeyFilter`). Where
  the A3 reducer prefilters one scan against the accumulated result *during* the join loop, the
  Yannakakis prepass runs *before* the main join: it materialises each relation of an **acyclic** BGP
  once, then sweeps the join tree bottom-up (leaf→root) and top-down (root→leaf), semijoining each
  relation against its neighbours so that no "dangling" tuple (one that joins with nothing downstream)
  is ever materialised by the join — directly cutting the intermediate-result blow-up. Routing reuses
  the executor's existing GYO acyclicity test (`bgp_is_cyclic`/`bgp_uses_binary`): **acyclic ⇒
  semijoin-reduce then join; cyclic ⇒ existing LFTJ, unchanged**. A semijoin is a pure FILTER (removes
  only rows the final join would itself drop), so the RESULT is **identical** to the feature-off binary
  plan — `query`/`query_json`/etc. return the SAME answers (proven by the on-vs-off equivalence suite
  `tests/differentials/yannakakis_differential.rs` over chain/star/snowflake/cyclic/empty/no-reduction shapes). The
  prepass is **cost-gated** — skipped when the intermediates are already tiny (a pure-overhead guard) —
  so a tiny BGP transparently uses the ordinary binary plan. Payoff on chain/snowflake workloads is a
  measurable hypothesis for the canonical perf host (bead `sq-0g6g`), not a baked-in number. When off,
  zero of this code compiles and the default native + wasm builds are byte-identical (no new deps; no
  `unsafe`).
- **DP join-order enumerator (DPccp)** is the `dp-planner` cargo feature (bead `sq-iywur`;
  Moerkotte & Neumann, VLDB 2006; made default-on for `sparq-cli` by bead `sq-7d3dj.30.5`).
  The library leaves the feature off by default. When compiled, DP is active on
  eligible binary groups with at least three patterns. It minimizes the sum
  of estimated intermediate cardinalities (`Cout`) by default. For a star with a
  deadline or cancellation flag, the planner can also price leaf scans
  and index lookups. This requires a common key and a pattern whose only
  variable is that key. With a budget, a large pending update set can defer
  ordered reads to the ordinary plan. At most one arm may lack
  evidence of uniqueness on the key. Pending changes to a predicate prevent
  its saved counts from establishing uniqueness. The planner treats distinct subject
  counts as evidence only if the store has the PSO index. In parallel
  builds, an interruptible star with a leaf large enough for a parallel
  scan keeps `Cout` and the generic executor unless the smallest key-only
  range has at least one other parallel-sized leaf to probe and probing
  each such leaf costs less than scanning it.
  The planner compares range estimates before executing any joins.
  Use these helpers to change the planner for the calling thread.
  ```rust
  // Cargo.toml: sparq-engine = { version = "0.1", features = ["dp-planner"] }
  // Default-on — no install required; DPccp fires for BGPs with ≥3 patterns within budget.
  let rows = sparq_engine::query(&graph, sparql)?;
  // Explicit opt-out (restores greedy GOO for this scope):
  let greedy = sparq_engine::without_dp_planner(|| sparq_engine::query(&graph, sparql))?;
  // Explicit install at a custom budget:
  let rows = sparq_engine::with_dp_planner_budget(1024, || sparq_engine::query(&graph, sparql))?;
  ```
  A top-level SELECT projection directly over a plain BGP can execute the
  winning splits with ordered scans and index bind joins. Each split must
  share exactly one variable, and each pattern must have distinct variable
  slots. A selective subtree can drive a leaf lookup. Other scans can use
  the optional `semijoin-bitmap` prefilter. Under a deadline or cancellation
  flag, the executor accounts for block decoding when choosing between
  compressed lookups and an ordered scan. In parallel builds, a selective
  non-star BGP with fixed predicates on raw indexes can also try a chain
  of bind joins when the estimated savings justify avoiding a parallel scan.
  A pair of leaves that `Cout` can merge directly contributes no scan savings.
  The chain adds one leaf at each join. The estimated cost of probing with
  the actual driver must stay below the cost of scanning that leaf or
  the smallest parallel scan, whichever is larger. The original `Cout` tree
  takes over if this limit is reached or the seed and intermediate results
  exceed their shared row allowance. The executor counts matching pairs
  before filtering. It can check a new key against the next leaf's ordered
  range before copying a row, then join all matches to preserve duplicates.
  It can reuse columns once neither the projection nor any pending leaf
  needs them. A deadline or cancellation still stops the query.
  When the largest range is a leaf at the projected root and all other
  leaves are small, the executor can skip it for an empty sibling.
  If the sibling produces fewer rows than every input and probes save a
  parallel scan, the executor can probe that leaf within the same row
  allowance. If the probe exceeds the allowance, the executor scans the
  leaf and joins it with the completed sibling.
  For a wide interruptible SELECT on native parallel builds, a subject
  star can start from a small, exact key-only range on raw indexes.
  Each other arm must have a fixed predicate and cost less to probe
  than to scan. The executor requires a large scan beside a pair of
  ordered payload scans in the original tree. It bounds the total seed,
  intermediate and final rows by the scan savings and a fixed cap.
  Exceeding either bound discards the trial and runs the original tree.
  An interruptible join tries to merge compatible ordered ranges directly,
  skipping gaps in the keys. On compressed indexes it does so only when
  both leaves need scans.
  Other connected inputs use a merge or hash join.

  A deadline, cancellation flag or row or byte limit allows indexed joins.
  With a row or byte cap, the executor checks known projection counts before
  copying rows and limits speculative reservations for chain probes. Merge and
  hash joins in the indexed plan and direct merges of scan pairs check growing
  results at their output width. The executor also checks each completed
  intermediate at its own width. An indexed bind sizes the matches for each
  key against the remaining allowance before copying them. For two
  materialized inputs sorted on the same key, the indexed plan checks the
  matching runs first. A large candidate product switches the join to hash
  probing, which checks the limit for each probe row. Extra shared columns
  still have to match. Direct join indexes and sparse maps count toward the
  byte limit. Input charges cover the small membership bitmaps.

  A grouped scan can maintain counts and inline integer sums per group.
  When a fold lays out members it charges one ID per scanned row along
  with its grouping storage. Under either cap, `GROUP_CONCAT` uses the
  ordinary grouping path. For ordered strings the executor checks that
  the range qualifies for top-k selection before choosing a capped scan.

  If an eligible fast plan exceeds either cap, the executor starts over on
  the ordinary path. Updates and nested budget scopes begin there. The executor
  checks the budget before choosing a fallback and before projection.
  A worker that observes cancellation during parallel hash probing or
  JSON serialization reports it even if the flag is
  later cleared.

  Evaluation-capacity checks, tracing and modifiers such as `LIMIT` or
  `OFFSET` exclude the plain root SELECT plan. A projection directly over
  a connected conjunction of at least three patterns can still use a fast
  projected join under a cap. It can select up to four variables. After
  scan filters are pushed down, each remaining `FILTER` must use only
  projected variables. A filter that needs another column or contains
  `EXISTS` keeps the ordinary join. Projection expressions, `VALUES` and
  modifiers between the projection and the join also keep the ordinary
  join. On that path, merge and bind joins check row and byte limits at
  group boundaries. At each check a row or byte failure takes priority
  over a concurrent interruption. A declined optimization leaves the generic DP
  executor available. DP falls back to greedy GOO
  for fewer than three patterns, disconnected groups or exhausted enumeration
  budgets. Cyclic groups use Leapfrog Triejoin. DPhyp and interesting orders
  in the DP table remain unimplemented.
- **Membership-cluster pre-materialisation** is the non-default `cluster-materialize` cargo feature
  (bead `sq-7d3dj.30.14`; SP2Bench q07, research/sp2bench-complex-shape-deficit.md §5). It
  targets the container-membership idiom `?bag ?member ?doc` — a pattern with an UNBOUND predicate (the
  `rdf:_n` bag members are ordinary triples, so no single bound-predicate scan enumerates a whole bag).
  When such a pattern sits in a BGP next to a small BOUND-predicate anchor it shares exactly one variable
  with (q07's `?doc2 dcterms:references ?bag`), greedy GOO bind-joins the ~250k-row unbound-predicate
  relation per driver binding through the widest permutation. With the feature on, `cluster::detect`
  spots the shape and the executor evaluates the `{anchor, membership}` pair **standalone** (the anchor
  bounds the shared variable to a small set → a few-thousand-row relation) and **natural-joins** it to the
  rest. It is **ORDER-ONLY**: a BGP is a commutative/associative natural join, so partitioning into two
  connected sub-BGPs and joining yields the SAME row bag as greedy — both sub-BGPs are evaluated
  UNCORRELATED, so there is no sideways-information hazard (only one evaluation of the cluster; the
  materialised relation is the full union-compatible superset), and natural join preserves multiplicity
  exactly (no dedup). `detect` **DECLINES** (unchanged greedy plan) on any non-matching shape — not
  exactly one membership pattern, an anchor variable that leaks into the rest, a pushed-down scan filter
  on a cluster pattern, or the cost gate unmet. Proven by `tests/cluster_materialize_differential.rs`
  (randomised shapes + nested-OPTIONAL + multiplicity + a non-vacuous mutation check, run in BOTH feature
  states). The end-to-end q07 win is a measured hypothesis for the canonical perf host (bead
  `sq-7d3dj.30.6`), not a baked-in number. When off, zero of this code compiles, the default native +
  wasm builds are byte-identical, and no new dependencies are added (no `unsafe`).
- **Pre-execution algebra rewrite pass** is the `algebra-rewrite` cargo feature — non-default in the
  sparq-engine LIBRARY, but lit BY DEFAULT in the shipped `sparq-cli` + `sparq-server` binaries and in
  the conformance/differential-fuzz harnesses (sq-7d3dj.30.13), so it is what real users and
  the canonical benchmarks execute (bead
  `sq-7d3dj.30.1`; design record `research/sp2bench-complex-shape-deficit.md` §2.1/§2.5/§4). With it ON,
  `PreparedQuery::parse` (the single seam every string query entry point funnels through) and the two
  EXPLAIN parse sites run the parsed `spargebra` algebra through `sparq_engine::rewrite::rewrite_query`
  BEFORE evaluation. Two rewrites: **(a) equality substitution** — a `FILTER(?v = <iri>)` (also
  `<iri> = ?v` / `sameTerm(?v, <iri>)`) whose `?v` occurs in the group's triple patterns folds the IRI
  constant INTO those patterns (turning a post-join FILTER over every enumerated row into a
  constant-seeded indexed scan; `?v` is re-bound via `Extend` so it stays in scope), and **(b)
  anti-join** — `FILTER(!bound(?v), LeftJoin(A, B))` becomes `Minus(A, B)` when `?v` is certain in `B`,
  absent from `A`, and `A`/`B` share a certain variable (no variable of a `SERVICE` is certain: its
  solutions may omit a binding). **IRI-only:** rewrite (a) fires ONLY for
  `NamedNode` constants (`=` on IRIs is term-identity, so the substitution is exact); a **literal**
  equality (`?v = 1`, `?v = "1"^^xsd:decimal`) is NEVER rewritten — this is the deliberate avoidance
  contract for the open value-equality/decimal bug `sq-lr2ii`. Every rewrite is **bag-result-equivalent**
  (`query`/`ask`/`count`/`query_json` return the SAME answers on vs off — proven by
  `tests/rewrite_pass.rs` plus the W3C conformance ratchet, which CI runs with the feature ON — the
  `sparq-conformance` harness lights it, and the nightly sparq-vs-oxigraph differential fuzzer covers
  the `FILTER(?v = <iri>)` trigger shape ON too since sq-7d3dj.30.13), and a shape that does
  not exactly meet a rewrite's conditions is left **verbatim** (conservative). `From<Query>` and
  `from_query_with_versions` retain the supplied algebra. For a plain projection over
  `?s <urn:kind> <urn:T> . ?s ?p ?o FILTER(?p = <urn:property>)`, the executor can
  compare the cost of grouped subject lookups with scanning the filtered predicate
  range. When a scan is cheaper, it walks both ranges in subject order without
  materialising the anchor subjects. Each matching object contributes a row
  even when only the subject is projected. Prepared execution under
  `strict_numeric_capacity`, `temporal_year_range` or `canonical_answers` uses the retained
  original algebra to preserve operand checks and ordered ties.
  Prepared parameter binding retains both plans; `with_query` evaluates its replacement algebra
  as supplied. The prepared result cache keys and evaluates the plan selected for those limits;
  text EXPLAIN ANALYZE uses that plan too. Template rendering retains the original operands for
  subsequent execution under capacity limits. Preparation uses
  `rewrite::rewrite_query_ref(&Query) -> Option<Query>`: passes report changes through `Some`,
  while `None` leaves the input in place without cloning algebra or comparing complete queries.
  The owning `rewrite::rewrite_query(Query) -> Query` remains available as a convenience wrapper.
  When off, zero rewrite code compiles, the
  default native + wasm builds are byte-identical, and no new dependencies are added (no `unsafe`).
- **Spatial joins** (feature `spatial-join`, on by default and turned on by `sparq-geo`) use [the GeoSPARQL provider](../geosparql/SKILL.md) installed with
  `with_spatial_index` and matching registered functions. For a mandatory filter such
  as `geof:sfIntersects(?a, ?b)` between disconnected groups, the engine normally
  batches the smaller set of distinct indexed IDs. For a few rows against a
  large group it can check pairs directly if the product fits the budget. `SpatialProvider::join_candidates`
  receives a `SpatialJoinQuery` and a probe range. For `0..0`, return `Some(vec![])`
  to proceed or `None` (the default) to decline. The engine checks the dictionary
  and relation with empty ID lists before scans and can check a sample pair for
  distance. For each real probe return distinct IDs from the sorted target list
  covering every possible match. If the provider declines after the scans, the
  engine reuses the evaluated groups. Mandatory conjuncts can prune rows before
  the spatial join. Each remaining unindexed value pairs with the entire opposite
  input. The join charges candidates at their joined width before the exact
  spatial FILTER. This can exceed a budget that admitted a cyclic multiway plan.
  EXPLAIN shows a conditional plan. ANALYZE labels the join when the index supplied candidates.
  A usable value join takes priority when both edges are present.
- **Equality-FILTER → value join** is the `value-join` cargo feature (bead
  `sq-7d3dj.30.7`; the SP2Bench q05a/q12a star-intersection shape). It is off in the
  sparq-engine library default and on in the sparq-server default build. With it ON, a conjunctive group
  whose triple patterns form variable-DISJOINT connected components glued only by a top-level
  `FILTER(?a = ?b)` conjunct evaluates each component separately and joins them with a hash join
  keyed on the equality, instead of materialising the cross product and evaluating `=` per row.
  A mandatory residual equality such as `FILTER(?name = "Alice")` or `FILTER(true = ?flag)`
  can also seed index scans for an object variable in a group of one or two patterns.
  Larger groups and groups with a pushed scan predicate keep their original join order
  so a literal lookup cannot displace a selective range scan. For a component join, only
  filters local to that component can seed it. A filter such as
  `FILTER(?v = ?w && ?v = "active")` spanning two components runs after the join.
  Strings use a dictionary lookup. Booleans probe both spellings of the value. For numeric
  and language-tagged keys, the planner can inspect distinct object IDs in its smallest
  pattern and falls back if the candidate set grows too large. Text EXPLAIN shows bound scans
  for direct lookups and labels the fallback plan for runtime enumeration. ANALYZE records
  the stored terms and IDs and distinguishes an empty enumeration from a dictionary miss.
  If an absent pattern constant rules out the group before scanning, ANALYZE omits the
  candidate IDs. A probe that runs and finds no rows still appears in the trace.
  The original FILTER rechecks candidates, so decimals that round to the same floating-point
  value stay distinct. A projected variable retains its stored term, e.g.
  `"1"^^xsd:boolean` when the constant was `true`. The algebra rewrite remains IRI-only.
  The value planner itself requires mandatory equality conjuncts, filters without function calls or
  EXISTS, no triple-term patterns, no strict numeric capacity, temporal year range or
  canonical answers, and no proof trace. Date and dateTime keys distinguish the family and timezone presence, adjust
  for offsets and preserve every significant fractional digit. Float comparisons include
  candidates from numeric promotion. The join polls deadlines and cancellation flags.
  Row and byte limits apply to each component and the cumulative candidate pairs of each
  join, including fallback comparisons and pairs rejected by filters. This can be stricter
  than a product that checks separate blocks, so an eligible query that exceeds a limit
  retries once with the original plan. Literal seeding declines correlated evaluation and
  constants without a safe key, including floats and dates. ASK can probe
  from one anchor through a shared endpoint to the other before evaluating both
  components. A candidate must pass SPARQL value comparison. A miss resumes the
  component plan because distinct RDF terms can denote equal values. ASK and LIMIT
  can stop the join early, including below UNION, OPTIONAL and BIND. EXPLAIN shows
  the cap (one for ASK, otherwise OFFSET plus LIMIT) and when the plan tries leading
  blocks before reading full components.
  Budgeted ANALYZE keeps that cap, even with only a deadline or cancellation flag.
  Unbudgeted ANALYZE can count a direct join in full. A join marked `stopped at cap`
  retains its estimate but contributes no q-error.
  With `dp-planner`, an unordered projection or ASK can reduce the rows materialized
  in filtered UNION arms. Two constant tests on one subject must supply a single key.
  Ordinary sideways information passing binds the IRI before the arm checks a mandatory
  inequality against it. Right-nested conjunctions use the ordinary plan.
  With `id-filter-fastpath`, each inequality must also involve the key or a subject
  so object-only comparisons retain the ordinary plan. ASK can stop after a short arm
  yields a complete match that passes its FILTER. The arms share one probe allowance.
  Small ranges and inconclusive probes keep the planned join trees. SELECT evaluates
  both arms for multiplicity.
  The `value-join` test suite compares result bags with these optimizations disabled.
- **Materialised-view / query-result cache** is the non-default `result-cache` cargo feature (bead
  `sq-a9cn`): `ResultCache::new(capacity)` is a bounded, version-aware LRU that stores a SELECT/ASK
  `QueryResult` keyed by algebra, graph version, EBV and EXISTS semantics, canonical answer rules
  and numeric and temporal capacity settings. You can
  serve a prepared query through `cache.get_or_eval_prepared(&graph, &query, version, &budget)` (returns an `Arc<QueryResult>`). It re-serves
  the same read query against a slowly-changing graph without re-executing. **Soundness contract**:
  the engine evaluates against a borrowed `&Graph` and can't see mutations, so the **caller bumps the
  `u64` version on every mutation** (`apply_delta`/`update`/reload) — a hit is only returned for the
  current version. **Non-deterministic queries are never stored** — `NOW`/`RAND`/`UUID`/`STRUUID`/
  `BNODE`, a remote `SERVICE`, or any custom function / aggregate; `is_cacheable(&query)` reports this
  conservatively, and `get_or_eval` evaluates those fresh every time. Keying on the parsed algebra
  makes the cache insensitive to whitespace / comments / prefix spelling. `cache.stats()` exposes
  hit/miss/entry counts; `cache.clear()` drops all entries. When off, zero cache code compiles, the
  default build is byte-identical, and no new dependencies are added.

  ```rust
  // Cargo.toml: sparq-engine = { version = "0.1", features = ["result-cache"] }
  use sparq_engine::{PreparedQuery, QueryBudget, ResultCache};
  let cache = ResultCache::new(256);          // up to 256 distinct results, LRU
  let q = PreparedQuery::parse("SELECT ?s WHERE { ?s ?p ?o }")?;
  let mut version = 0u64;
  let r1 = cache.get_or_eval_prepared(&graph, &q, version, &QueryBudget::unlimited())?; // miss
  let r2 = cache.get_or_eval_prepared(&graph, &q, version, &QueryBudget::unlimited())?; // hit (same Arc)
  // ... mutate the graph, then bump the epoch so the next read re-evaluates:
  version += 1;
  let r3 = cache.get_or_eval_prepared(&graph, &q, version, &QueryBudget::unlimited())?; // miss (fresh)
  # Ok::<(), String>(())
  ```
- **First-use deletion projections** — enable on the direct core dependency with

  ```toml
  sparq-core = { version = "0.1", features = ["overlay-deleted-projections"] }
  ```

  Cargo unifies this feature for engine queries using that same core package.
  A merge covering all deletions caches their order immediately. Otherwise
  the default threshold is `ilog2(deletion_count)` passes per order. Sorting
  a subset counts toward that threshold. The feature sets it to zero.
  Concurrent readers share one initializer. Changing the deletion set resets
  its projections and pass counts. Forks and snapshots share built projections
  and copy the underlying update sets. Measure the intended workload with
  `bench/overlay-count` to compare the two policies.
- **Sharing one `Graph` across server threads** — a `sparq_core::Graph` (and its read-only
  `GraphSnapshot`) is **`Send + Sync`** (guaranteed by a compile-time assertion in `sparq-core`), so
  it can be shared across the async handlers of an axum/actix/tower server directly with
  `Arc<RwLock<Graph>>`. To skip that boilerplate, enable the non-default **`shared` cargo feature**
  on `sparq-core` (bead `sq-yj76l`, gh #1121) for `shared::SharedGraph` — a cheaply-cloneable handle
  (`SharedGraph::new(graph)` / `.clone()` is an `Arc` bump) with three access paths: `.snapshot()`
  hands out a cheap immutable point-in-time `GraphSnapshot` you query **lock-free** for the request
  (the recommended read-heavy path — the write lock is held only for the O(overlay) snapshot clone),
  while `.read()` / `.write()` give RAII `RwLock` guards for ad-hoc locked access. It is `std::sync`
  only (no new dependency) and off by default, so the lean default / wasm build pays nothing.

  ```rust
  // Cargo.toml: sparq-core = { version = "0.1", features = ["shared"] }
  use sparq_core::shared::SharedGraph;
  let shared = SharedGraph::new(graph);          // drop into axum `State`, clone per handler
  let snap = shared.snapshot();                  // cheap immutable view; query it lock-free
  let _n = snap.len();
  shared.write().apply_delta(&[], &[])?;          // exclusive write lock only for the mutation
  # Ok::<(), String>(())
  ```
- **MVCC / ACID transaction isolation** is the non-default `txn` cargo feature (bead `sq-it1x`):
  `txn::TransactionManager::new(graph)` owns one logical graph and hands out **snapshot-isolation**
  read transactions (`begin_read()` → a cheap point-in-time view that derefs to `&Graph`, immune to
  later commits) and serialized **write** transactions (`begin_write()` → a copy-on-write fork).
  `WriteTxn::update(sparql)` applies SPARQL `UPDATE`s to the private fork (read-your-own-writes via
  `w.graph()`); `commit()` returns the new `u64` version, or `CommitError::Conflict` under
  **first-committer-wins** if a concurrent writer published an overlapping write set since the txn
  began (the whole body is then discarded — atomic rollback). A stale but *non*-conflicting writer's
  resolved delta is replayed onto the current generation, so no commit is lost. For a single writer
  the conflict check never fires (SI = serializability); durability is inherited from a directory-
  backed graph's WAL. Built on the COW delta-overlay substrate; when off, zero txn code compiles and
  the default build is byte-identical (no new deps).

  ```rust
  // Cargo.toml: sparq-engine = { version = "0.1", features = ["txn"] }
  use sparq_engine::txn::{CommitError, TransactionManager};
  let m = TransactionManager::new(graph);
  // Snapshot-isolation read: this view never changes underneath us.
  let snap = m.begin_read();
  let _n = sparq_engine::count(&snap, "SELECT * WHERE { ?s ?p ?o }")?;
  // Write txn: fork, mutate the private copy, commit (first-committer-wins).
  let mut w = m.begin_write();
  w.update("INSERT DATA { <http://ex/s> <http://ex/p> <http://ex/o> }")?;
  match w.commit() {
      Ok(version) => println!("committed as v{version}"),
      Err(CommitError::Conflict { .. }) => { /* retry against the new state */ }
  }
  # Ok::<(), String>(())
  ```

  `execute_txn_with_retry` (bead `sq-it1x` follow-up) wraps the begin/update/commit loop
  above with automatic retry on `CommitError::Conflict`: it owns the transaction lifecycle
  (the closure must not call `commit`/`rollback` itself), retries up to `max_attempts`
  total tries with a caller-supplied delay between attempts, and returns `RetryError::Update`
  immediately (no retry) if the closure's own update fails, or `RetryError::Exhausted` if
  every attempt conflicted. `decorrelated_jitter_backoff` is a dependency-free jitter
  generator (AWS's "Exponential Backoff and Jitter") for the delay argument — it keeps the
  `txn` feature's zero-new-dependency contract (no `rand` crate). Recommended for
  claim-style job-queue updates against a single-sequenced-writer store: claim **one row
  per transaction** (conflict detection is per-triple, so disjoint single-row claims never
  conflict with each other) and let each caller's jittered backoff decorrelate retries on a
  hot row.

  ```rust
  // Cargo.toml: sparq-engine = { version = "0.1", features = ["txn"] }
  use sparq_engine::txn::{decorrelated_jitter_backoff, execute_txn_with_retry, TransactionManager};
  use std::time::Duration;

  let m = TransactionManager::new(graph);
  let backoff = decorrelated_jitter_backoff(Duration::from_millis(5), Duration::from_millis(200));
  let version = execute_txn_with_retry(&m, 5, backoff, |txn| {
      txn.update(
          "PREFIX ak: <http://example.org/ak#> \
           DELETE { ?t ak:status \"pending\" } \
           INSERT { ?t ak:status \"claimed\" } \
           WHERE  { SELECT ?t WHERE { ?t ak:status \"pending\" } LIMIT 1 }",
      )
  });
  # Ok::<(), String>(())
  ```
- **Default cargo features** (`parallel`, `regex`, `digest`, `canonical-answers`, `spatial-join`, `lateral`):
  `canonical-answers` adds [canonical answers](#canonical-answers); `spatial-join` joins geometries
  through an installed spatial index; `regex` powers REGEX/REPLACE; `digest`
  powers MD5/SHA*; `lateral` evaluates [`LATERAL`](#lateral); `parallel` enables rayon
  scan/join/sort/aggregate. The **wasm** crate
  (`sparq-wasm`) disables defaults, so on `wasm32-unknown-unknown` REGEX/hash builtins, `LATERAL`
  and `QueryBudget::deadline` are absent (`max_rows` still works) unless `sparq-wasm` forwards its
  `regex` / `digest` / `lateral` features. NOW()/RAND()/UUID()/STRUUID() need `wasm-volatile-builtins` on
  wasm32. Standalone browser builds can generate blank node identifiers without enabling
  those functions. Native builds always include them.
- **Composition**: `with_functions` and `with_view` install thread-locally (propagated into rayon
  workers), nest in either order, and uninstall on return/unwind. The registry is cheap to clone
  (`Arc`-shared) — build once, reuse across queries/threads.
- **Performance**: `query_json` avoids per-cell `Term` allocation; `count` avoids materialisation;
  prefer `PreparedQuery` when running one query against many graphs (e.g. continuous/RSP queries).
- **CLI/HTTP alternative**: `sparq-cli` and `sparq-server` (W3C SPARQL Protocol, `?explain=`,
  result formats JSON/XML/CSV/TSV, `/metrics`) wrap this same surface if you don't want to embed.
- **Apache Arrow columnar import/export** is the opt-in `sparq-arrow` crate (separate leaf crate +
  its own `arrow` feature, both OFF the default build — the `arrow-*` deps NEVER reach
  `sparq-core`/`sparq-engine`/wasm). `sparq_arrow::to_record_batch(&QueryResult) -> RecordBatch`
  projects a SELECT result into one Arrow **struct column per variable**, and
  `sparq_arrow::from_record_batch(&RecordBatch) -> Result<QueryResult, ArrowError>` is its
  checked inverse —
  `Struct<kind, value, datatype, language, direction>` (all nullable `Utf8`; the field names are
  `sparq_arrow::RDF_TERM_FIELDS`). Faithful & round-trippable: an **unbound** binding is a `null`
  struct slot (distinct from a bound empty string); `xsd:string` is written **explicitly** (not
  elided). Honest v1 boundaries — **no numeric narrowing** (`42^^xsd:integer` is the string `"42"`
  + a datatype field, not an `Int64`; a typed-column view is a follow-up) and **triple terms are
  stringified** to N-Triples in `value`. Import rejects malformed schemas, term kinds, and
  incompatible field combinations instead of guessing. The intended on-ramp into
  Polars/DuckDB/pandas; a
  `sparq-py` `Graph.query_arrow() -> pyarrow.Table` PyO3 binding is a follow-up (bead `sq-lt1ml`).

## See also

- `rust-parallel-parsing` / `fused-decompress-parse` — fast/compressed RDF ingest into a `Graph`.
- `hdt-format` — loading `.hdt` archives into a `Graph` (`sparq-hdt`).
- `sparq-arrow` — opt-in Apache Arrow columnar import/export between a SELECT `QueryResult`
  and a `RecordBatch` (one struct column per variable) for dataframe interoperability.
- `sparql-formal-semantics` — the algebra/semantics reference for the SPARQL fragment.
- `noir-circuit-patterns` / `verifiable-credentials-zk` / `mpc-protocols` — the ZK/MPC estate built
  on the `zk` trace seam (non-default `zk` feature; consumed by `sparq-zk`).

### Exact arithmetic operand validation (GPT-6)

The exact-decimal shortcuts in interpreted and compiled comparisons validate
integer/decimal lexical syntax and subtype facets before parsing an operand.
The same gate covers literal constants, local `VALUES` bindings and graph IDs,
including compressed graphs. `builtin_edges.json` records bounded REC error
cases; an optional `dataset_ntriples` field supplies the authenticated data for
stored-term cases. Invalid numeric RDF terms remain stored but produce arithmetic
expression errors; their EBV is false. This does not extend finite arithmetic.
