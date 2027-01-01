# Federation client execution

The [planning skill](../SKILL.md) covers source selection, join costs and pushdown.
The native client executes those plans.

- **Phase 5 streaming operators** (`sq-vtba`) — the streaming counterpart of the Phase-3
  interpreter, built on `sparq_fedplan::StreamJoin`. `sparq_fedclient::stream`'s
  `SolutionStream` is a bounded, backpressured `Iterator` over a `std::sync::mpsc::sync_channel`
  (the channel bound IS the backpressure); `operators::ScatterPool` is a **bounded blocking
  thread-pool** over the blocking transport — the ASYNC/RUNTIME decision (no async runtime is
  pulled in; all concurrency is `std`-only and confined to the opt-in crate). `StreamingJoin`
  drives `StreamJoin` over two `SolutionStream`s, bridging `oxrdf::Term` rows into
  the `Tuple` model losslessly via the term's canonical N-Triples form (`Term::Display` ↔
  `Term::from_str`). `stream_single_source` walks the same `JoinTree`, fans each leaf's blocking
  fetch onto the pool, and chains the leaves through streaming joins so results EMIT before the
  inputs are exhausted. The load-bearing invariant — the streamed multiset is **multiset-equal**
  to the Phase-3 materialised result for **any** source-arrival interleaving (and both equal
  local eval) — is driven on the real engine path under injected per-leaf delays + a forced spill
  in `tests/streaming_result_equals_phase3.rs`. A bind-classified join runs here as the
  same streaming symmetric hash join (identical result multiset).
- **Pushed-down execution of a whole SELECT** (`execute`): `Select::stream` sends the requests
  that `Select::requests` plans, so an exclusive group is one query with its filters. If several
  sources have triples for a pattern, each gets the filters on it, and also ORDER BY and LIMIT
  if it is the only pattern. Where `plan_bgp` picks a bind join and every source of the pattern
  takes `VALUES`, the solutions found so far go to the sources in blocks of `bind_block_size`
  keys. Each block is one request for each source, and `StreamOptions::workers` requests run at
  the same time. `Select::residual` returns the filters that no request applied. The caller
  applies them, and then ORDER BY, the projection and LIMIT. Joined groups (`{ … } { … }`) count
  as one pattern as long as each FILTER reads variables of its own group. Every answer gets its
  own blank node names, and a join on a blank node of two answers is an error. A triple that
  several sources return counts once.
- **Whole queries** (`federation`, feature `federate`): `Federation::query` splits a query into
  parts. A part whose triples all lie at one source goes there as one request, with OPTIONAL,
  paths, aggregates and EXISTS as far as the source supports them. A basic graph pattern over
  several sources runs through `Select::stream`. `sparq-engine` evaluates the rest here and
  reads the solutions of each part as a table, through a `SERVICE` handler inside the process.
  - The solutions found so far restrict the next part of a join, the right side of OPTIONAL
    and MINUS, and the patterns in EXISTS. Only variables that are bound in every solution,
    and never to a blank node, are used so.
  - Filters go as deep into the query as they mean the same there, for example into both arms
    of a UNION or to the left side of an OPTIONAL. So do limits, such as the one of ASK. A
    LIMIT without ORDER BY sends no further requests once there are enough solutions.
  - Only variables that the rest of the query needs are asked for. Where duplicates don't
    matter, as below DISTINCT, `GROUP BY` without aggregates, `MIN`, `MAX` or on the right side
    of MINUS, the requests say `SELECT DISTINCT`.
  - ORDER BY with LIMIT takes the first solutions of each source. SPARQL leaves the order of
    some values open, such as a number and a text. For these, the order of the source decides
    which solutions are among the first.
  - A path over several sources is followed step by step. Each step asks for the edges of the
    nodes that the step before found.
  - For EXISTS, the triples that its patterns can match are loaded into a local graph, over
    which the engine evaluates it.
  - `GRAPH` goes to the sources around each basic graph pattern, where that means the same.
    `GRAPH ?g` with one pattern, or with OPTIONAL and UNION between patterns, therefore needs
    no request for each graph. With a path, an aggregate or a LIMIT inside, the graphs that can
    have solutions are listed first and evaluated one after the other. FROM and FROM NAMED go
    along with each request.
  - Statistics describe the default graph of a source. For a pattern in a GRAPH, or in a query
    with FROM, each endpoint gets a probe with the same GRAPH and FROM. Without probes, every
    endpoint is asked. If the address of an endpoint sets `default-graph-uri`, it has no named
    graphs, as the SPARQL protocol says.
  - DESCRIBE gives the triples in the default graph that have the resource as subject, and
    goes on at blank nodes, like `sparq-engine`.
  - `NOW()` is one time for the whole query. `IRI()` stays here if the source could resolve it
    against another base.
  - If the query compares blank nodes of two answers, it runs again. Each source first gives
    its triples with blank nodes that match a pattern, in one answer. Together they are one
    more source in this process, and the others then leave out such triples. A path that can
    have length zero at any node needs all triples with blank nodes, which is a third run.
  - `tests/federate.rs` compares all this with the engine over the merged data, for random
    queries and random partitions of the data. The example `federate` prints an answer as JSON.
  - `Federation::query_partial` runs the same way over wrapped sources. The wrapper keeps the
    first failure of its source and gives an empty answer from then on. All requests pass
    through `FederatedSource::request`, also those to fragment servers. Missing triples can only
    remove solutions of a query without negation, aggregates or a sorted LIMIT, or leave a
    variable of an OPTIONAL empty. The code checks the query for that before it returns an
    answer with gaps.
- **Private sources** (`signed`): `SignedHttp` is a `Transport` and a `Fetcher` that signs in,
  for example to Solid pods. Give it one `Storage` for each base URL with credentials:

  ```rust
  let http = SignedHttp::from_guard(&guard).with_storage(
      Storage::new("https://pods.example/alice/")?
          .bearer(token)
          .default_graph(UNION_DEFAULT_GRAPH),
  );
  let source = http.endpoint("https://pods.example/alice/sparql");
  let found = discover("https://pods.example/alice/sparql", &http)?;
  ```

  Credentials go only to URLs under their base URL. A redirect out of it is an error, and a
  request that starts outside every storage stays without credentials. `default_graph` sends
  `default-graph-uri`: a Solid server keeps each document in its own graph, so patterns
  outside `GRAPH` need `UNION_DEFAULT_GRAPH`. `Storage::sign_with` takes a function of the
  method and the URL instead of a token, for tokens that expire and for DPoP proofs. The
  module doesn't log in and doesn't answer a server's DPoP nonce. Without credentials a pod
  answers from its public data, so a forgotten `Storage` gives fewer results, not an error.
- **Multi-source UNION-per-leaf fan-out** (`sq-7yf0`) — `materialize_multi_source` /
  `stream_multi_source` lift the single-source `InterpError::MultiSource` guard: a leaf the
  planner retained >1 source for is answered as the **bag-union** of every retained source's
  solutions for that pattern (SPARQL UNION's multiset semantics — concatenation, no de-dup,
  multiplicity preserved), resolving each candidate `source` index to its adapter through the
  `SourceResolver`. The streaming path fans each retained source's fetch onto the same
  `ScatterPool`, all feeding ONE per-leaf `SolutionStream` (a cloned `SolutionSink` per source
  job). Both fold the per-leaf unions through the unchanged left-deep `natural_join` /
  `StreamingJoin`. `tests/multi_source_union_result_equals_local.rs` proves the materialised
  AND streamed multi-source result equals local `sparq-engine` evaluation over the union of
  every source's graph. The single-source entry points keep the fail-closed `MultiSource`
  contract — multi-source is the opt-in entry point.
- **Phase 6 the brTPF + TPF fragment adapters** (`sq-2qze`): `source::TpfSource` (plain TPF —
  materialise a fragment to exhaustion, no bind-join) and `source::BrTpfSource`
  (bindings-restricted — push `maxMpR`-bounded binding blocks per request, the standardised
  brTPF bind-join), both over the `FragmentTransport` seam, with count-metadata
  (`hydra:totalItems`) cardinality surfaced as a one-pattern `SourceDescriptor` for this
  planner. The fragment adapters answer one triple pattern **completely** and return typed
  `FragBinding`s via `solutions(...)` (a fragment server speaks triples, not
  SPARQL-Results-JSON, so their `FederatedSource::execute` is a deliberate `Unsupported` that
  points at `solutions`).
  - **Native HTTP `FragmentTransport` + interpreter wiring** (`sq-yzca`):
    `source::HttpFragmentTransport` (native-only — ureq behind the SAME default-deny SSRF
    resolver as the SRJ `HttpTransport`) is the production seam. It serialises a `FragPattern`
    into the Hydra TPF query string (`?subject=&predicate=&object=`, percent-encoded N-Triples
    terms), attaches a brTPF binding block as the `values` parameter (the server's text wire),
    follows the opaque `hydra:next` page URL to exhaustion, and parses the Turtle/TriG body
    (oxttl `TriGParser`, a Turtle superset) — splitting Hydra/VoID **control** triples
    (`hydra:totalItems`/`void:triples` → count; `hydra:next` → next link) from **data** triples
    (kept only when they match the requested pattern). The `operators` interpreter is wired:
    `fetch_leaf_relation` dispatches on `source_type()`, routing an endpoint/local leaf to the
    SRJ `execute` path and a TPF/brTPF leaf to the typed `solutions` path (lowered via
    `planner::lower_leaf_fragment`), converting `FragBinding` rows back to `oxrdf::Term` so a
    fragment leaf equi-joins with an endpoint leaf. A brTPF leaf currently runs as a complete
    unbound scan the interpreter hash-joins locally (the same discipline the Phase-3 interpreter
    applies to `JoinAlgo::Bind`); the streamed per-block bind-join feeder is a later phase.
  - **brTPF binding-block wire codec** (the `wire` module, `sq-6ihg`, follow-up to the
    server's `sq-dxhb`): the brTPF bind-join attaches a SET of upstream solution mappings (a
    `&[FragBinding]` block, at most `maxMpR`) to each fragment request, and that block is
    re-sent on every request of a bind nested-loop join. The sparq server parses it from a
    **line-oriented TEXT wire** — one mapping per line, space-separated `position=term` pairs,
    each term fully N-Triples-decorated — which is readable but verbose: it repeats the
    `s=`/`p=`/`o=` key and the `<…>`/`"…"`/`^^<…>` framing on every term. The `wire` module
    adds the **compact, self-describing BINARY mapping wire** the bead asks for
    (`encode_bindings` / `decode_bindings`) the client can emit instead, plus the text-wire
    writer (`encode_bindings_text`) so a client can speak EITHER form over the same
    `FragBinding` model (the server already parses the text one). The binary form's twofold
    compactness win: a 1-byte per-mapping header bitmask records which of `s`/`p`/`o` the
    mapping binds, so a position term carries **no** name bytes (the header bit IS the name),
    and a 1-byte kind tag distinguishes IRI / blank / literal so the bare lexical bytes follow
    length-prefixed with **no** `<>`/`""` framing. A binding over an arbitrary (non-position)
    variable name still round-trips losslessly via an overflow EXTRA section. The text writer
    takes the `FragPattern` too: a binding maps variable names to terms, and the pattern says
    which positions those variables hold. It returns an empty block when a binding shares no
    variable with the pattern, because such a block does not restrict the fragment.
    For such bindings `BrTpfSource::solutions` sends one unbound request. It leaves out
    bindings that give the predicate a literal or a blank node, sends nothing when none is
    left, and always returns each distinct match once. The text
    grammar itself is `sparq_engine::brtpf`, which the server's parser also uses. The binary
    container leads with a 4-byte magic (`BINARY_MAGIC`, ASCII `bTPF`)
    + a 1-byte `BINARY_VERSION` so a future revision is detectable, and `decode_bindings`
    validates every length against the remaining input, so a truncated / bad-magic / bad-
    version / bad-kind / varint-overflow buffer is a clean `WireError`, never a panic or OOB
    read (the crate is `forbid(unsafe_code)`). Position keys decode in a deterministic
    canonical `s`→`p`→`o` order, and the empty mapping μ₀ is skipped on encode (it does not
    restrict a fragment) exactly as the server's `parse_bindings` skips an all-blank line.
    **HONEST scope — a codec only:** it converts `&[FragBinding]` ↔ bytes / `String`; it
    issues no request. The native HTTP `FragmentTransport` (`HttpFragmentTransport`, `sq-yzca`,
    above) attaches the **text** form on the `values` query parameter (the carrier the server
    reads); this binary wire is the compact alternative a body-carrying transport emits.
- **Phase 7 adaptive re-planning** (`sq-ij5x`, the FINAL phase) — the client-side ANAPSID
  feedback loop, behind the extra default-OFF **`fedclient-adaptive`** feature (which pulls
  `sparq-fedplan/adaptive-replan`). `adaptive::execute_adaptive_single_source` runs the plan
  as a leaf-scan phase (fetch each leaf once through the real adapter, record its REAL observed
  row count into `RuntimeStats`) followed by an adaptive join-ordering phase that drives
  `sparq-fedplan`’s `AdaptiveExecutor`: at each operator boundary it re-invokes the planner on the
  **unjoined remainder** when an observation diverges past `divergence_factor`, adopting the
  cheaper suffix only when it clears the hysteresis margin — **at most once per boundary**, no
  thrash. `sparq-fedplan` decides when to re-plan. The client supplies observed
  cardinalities and joins the re-ordered suffix
  with the SAME materialised `natural_join`. Re-planning changes the plan, never the answer:
  `tests/adaptive_result_equals_static.rs` asserts the adaptive result equals both the static
  interpreter and ground-truth local engine eval across a genuine large-divergence switch.
  - **Multi-source (union-arm) adaptive loop** (`sq-xw8zz`):
    `adaptive::execute_adaptive_multi_source` lifts the adaptive path's `MultiSource` guard
    exactly as `sq-7yf0` did for the static/streaming interpreters — a leaf's retained arms
    are fetched per source (bag-union re-keyed onto the pattern header; a failed arm fails the
    leaf CLOSED, never a silent arm-drop), each successful arm's wall-clock fetch latency is
    recorded under its SOURCE index via `RuntimeStats::record_source_latency` (a failed arm
    records nothing — a transport error's duration would make a fast-failing source look
    attractively fast), and the observed leaf cardinality is the UNION count. That makes the
    planner's latency adjustment — slowest-arm default AND the opt-in `CardinalityWeighted`
    (sq-s5kd) — consumable from a LIVE run, not just planner-level tests, and is the live seam
    the deferred source-failover work needs. The final `RuntimeStats` is exposed on
    `AdaptiveOutcome::stats` (carry observations across queries / assert what the re-planner
    saw). `tests/adaptive_multi_source_result_equals_local.rs` holds the loop to the same
    merged-graph engine oracle as `sq-7yf0`, with two distinct live per-arm latencies.

With Phase 7 the **8-phase streaming federation client is feature-complete** (Phases 0–7 all
landed; epic **sq-dnko** closed). Multi-source UNION-per-leaf fan-out has since landed under
epic sq-3183 (`sq-7yf0`, above; the ADAPTIVE loop's union-arm counterpart is `sq-xw8zz`,
above). Still ahead as future beads under epic sq-3183: the brTPF bind-join in the
streaming operators, and the ANAPSID "adaptive operator" refinement (estimate a leaf's cardinality from a prefix
of its rows while still streaming it). See `crates/sparq-fedclient/README.md`.
