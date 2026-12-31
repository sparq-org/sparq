---
name: federated-planning
description: "Cost-based federated SPARQL source selection + bind-vs-hash join planning over already-fetched source descriptors, plus an ANAPSID-style non-blocking streaming join with operator spill, via the opt-in sparq-fedplan crate. Use when planning a federated BGP across multiple SPARQL endpoints from their served statistics (VoID property/class partitions + mined scs: characteristic sets): deciding which sources can contribute to each triple pattern (HiBISCuS recall-safe pruning + CostFed skew-aware cardinality), choosing a join order with per-join bind-vs-hash-vs-streaming algorithm selection (characteristic-set star cardinality for intermediate sizes), and executing a memory-bounded non-blocking symmetric hash join over incrementally-arriving sub-results (StreamJoin, spill to a backing store, result multiset-equal to a blocking join). Pure + deterministic planning, no network I/O. Off by default; does not touch sparq-core/sparq-engine's lean build. Also covers live adaptive RE-planning at stage boundaries (mid-execution plan switching when observed cardinalities diverge from estimates, or when a source is observed to be slow — per-source EWMA-smoothed latency is folded into the cost model as a documented heuristic bias toward faster sources, smoothing out transient spikes) via the further opt-in adaptive-replan feature (AdaptiveExecutor) — sound because BGP join is order-independent (latency changes ordering/cost only, never results), with mid-operator swap + live source failover deferred."
---

# sparq-fedplan — cost-based federated source selection + join planning

`sparq-fedplan` plans a federated SPARQL **Basic Graph Pattern** (BGP) across several
remote endpoints **from statistics already in hand** — it never contacts the network. A
caller fetches each source's descriptor once (the W3C VoID document a `sparq-server`
serves at `/.well-known/void`, including the mined `scs:` characteristic sets), and the
planner decides, deterministically:

1. **which sources can contribute** to each triple pattern, and
2. **a join order + per-join bind-vs-hash algorithm** over the selected sources.

It is the **opt-in public surface** for cost-based federation planning. Add it
explicitly and enable the `fedplan` feature; it is **not** in sparq's default build
(`sparq-core`/`sparq-engine` stay lean, the wasm artifact is unchanged unless you pull it
in). There is no `sparq-core`/`sparq-engine` dependency — it plans over descriptors only.

## Add the dependency

```toml
[dependencies]
sparq-fedplan = { path = "crates/sparq-fedplan", features = ["fedplan"] }
oxrdf = { version = "0.3", features = ["rdf-12"] }
```

The whole planner is behind the `fedplan` feature (off by default), so even a crate that
depends on `sparq-fedplan` pays nothing for it unless the feature is enabled.

## Build source descriptors

Either programmatically via the builder, or by parsing the served N-Triples document.

```rust
// `SourceDescriptorBuilder` is the (public, nameable) return type of `.builder(..)`; you only
// need to import it if you hold the builder in a `let` rather than chaining straight to `.build()`.
use sparq_fedplan::{SourceDescriptor, SourceDescriptorBuilder, SourceId, PredPartition, ClassPartition};

// Programmatic (VoID property/class partitions).
let src = SourceDescriptor::builder(SourceId::new("https://a.example/sparql"))
    .total_triples(10_000)
    .predicate(PredPartition { predicate: "http://xmlns.com/foaf/0.1/knows".into(),
        triples: 2000, distinct_subjects: 1000, distinct_objects: 1800 })
    .class(ClassPartition { class: "http://xmlns.com/foaf/0.1/Person".into(), entities: 1000 })
    .build();

// Or parse the served descriptor (the /.well-known/void N-Triples form, with scs: sets):
let parsed = SourceDescriptor::from_void_nt(SourceId::new("https://b.example/sparql"), nt)?;
```

Read the partitions back with `predicate(iri)` / `class(iri)`, or all of them with `predicates()` /
`classes()`, which iterate in no particular order.

A descriptor **parsed from VoID partitions is authority-incomplete** (it sees only
predicate/class authorities, never subject/object instance authorities), so
subject/object authority-pruning is disabled for it — recall-safe by construction. To
enable authority pruning, build via `.builder(..)` and call `.authorities_complete()`
only when you truly enumerate every authority the source mints (a HiBISCuS-style
capability set / `void:uriSpace` declaration).

Likewise, `.char_sets_complete()` on `SourceDescriptorBuilder` declares that the served
characteristic sets enumerate **every exact per-subject predicate set**; the descriptor's
`char_sets_complete()` accessor defaults to `false`. Rule C2 in `sparq-fedplan-mpc` trusts
this declaration before falling back to the unchanged per-predicate subject-count identity.
As with authority completeness, a false declaration can drop answers (lose recall): never
set it on a truncated summary. Both completeness declarations are **builder-only**; neither
has an RDF parse signal, so `from_void_nt` leaves them false and introduces no new RDF term.

A descriptor may also carry an **optional GenAI retrieval capability**
(`RetrievalCapability` — declared vector/text retrieval endpoints + a per-request
cardinality hint), served under the `sret:` vocab (`http://sparq.dev/ns/retrieval#`,
`RETRIEVAL_NS`) next to the VoID partitions and round-tripped via
`RetrievalCapability::to_void_nt` / `from_void_nt`. It defaults to absent
(`descriptor.retrieval() == None`) and is **advisory planner metadata only**:
`select_sources` consumes it as a STATIC candidate-ordering hint (sources declaring a
`cardinalityHint` order first, ascending by hint; undeclared keep index order after
them; source index tie-breaks — so with no hints the ordering is the historical
ascending-index order), but it can never change which triples answer a BGP: the
retained-source SET and every estimate are hint-independent (differential-tested; the
same answer-safe discipline as the cardinality estimators). Set it with
`.retrieval(..)` on the builder. sq-3uijg

## Select sources for a BGP (recall-safe)

```rust
use sparq_fedplan::{Bgp, TriplePattern, Term, Var, select_sources};

let bgp = Bgp::new(vec![
    TriplePattern::new(Term::Var(Var::new("s")),
        Term::Iri("http://xmlns.com/foaf/0.1/knows".into()), Term::Var(Var::new("o"))),
]);
let sources = [src];
let selection = select_sources(&bgp, &sources);
// selection[i].candidates: the sources retained for pattern i, with estimated_cardinality.
```

**Recall-safety invariant:** a source is pruned for a pattern *only when the descriptor
proves it holds no matching triple*. A missing predicate partition prunes a bound
predicate, except `rdf:type` when the source declares any class partition.
A declared class section excludes absent classes. An absent subject or object authority
prunes *only* when the authority set is complete. On any uncertainty — open predicate, incomplete authority set, absent
class section — the source is **kept**. The cardinality estimate never prunes (a source
with a tiny or zero estimate is still retained). This is HiBISCuS's design goal: maximise
pruning subject to never losing a result.

### Optional live pattern probes in `sparq-fedclient`

`sparq-fedplan` itself remains pure and never contacts the network. When served VoID statistics
are missing, the separate federation client can refine its `PatternSources` through the
default-OFF `sparq-fedclient/pattern_probe` feature (which implies `fedclient`):

```toml
[dependencies]
sparq-fedclient = { path = "crates/sparq-fedclient", features = ["pattern_probe"] }
```

Create one `PatternProbeSession` per query, using the same SSRF-policy-controlled `Fetcher` as
capability discovery, then pass endpoint/optional-descriptor pairs in planner source-index order:

```rust
use sparq_fedclient::{
    select_sources_with_pattern_probes, PatternProbeConfig, PatternProbeSession, ProbeSource,
};

let fetcher = sparq_fedclient::discovery::HttpFetcher::new();
let mut session = PatternProbeSession::new(&fetcher, PatternProbeConfig::default());
let selection = select_sources_with_pattern_probes(
    &bgp,
    &[ProbeSource {
        endpoint: "https://example.org/sparql",
        descriptor: discovered_descriptor.as_ref(),
    }],
    &mut session,
);
```

Up to four probes run at the same time; `PatternProbeSession::with_workers` changes that. The
request budget is per query and counts every ASK/SELECT HTTP request, first the ASKs of all
pairs, then the SELECTs. Repeated source-pattern pairs are cached. Served VoID cardinalities issue no probe. Recall safety is
load-bearing: only an exact ASK `false` removes a source. Timeout, HTTP/parse error,
inconsistent responses, or budget exhaustion retain it with the uniform fallback. A successful
capped SELECT row count replaces that fallback and can change ranking/join order, never the
answer multiset. sq-fx5id.

## Answer a whole query (`sparq_fedclient::Federation`)

The federation client also runs queries. Its default-OFF `federate` feature (which implies
`pattern_probe`) answers SELECT, ASK, CONSTRUCT and DESCRIBE over several endpoints as if their
data were one dataset:

```rust
use sparq_fedclient::{discovery::HttpFetcher, EgressGuard, Endpoint};
use sparq_fedclient::{Answer, Federation, Member, PatternProbeConfig};
use std::sync::Arc;

let http = HttpFetcher::new();
let mut members = Vec::new();
for url in ["https://a.example/sparql", "https://b.example/sparql"] {
    let source = Endpoint::with_guard_native(url, EgressGuard::deny_private());
    members.push(Member::discover(url, Arc::new(source), &http)?);
}
let federation = Federation::new(&members).probing(&http, PatternProbeConfig::default());
if let Answer::Solutions(solutions) = federation.query("SELECT * { ?s ?p ?o } LIMIT 10")? {
    println!("{} solutions", solutions.rows.len());
}
```

A `Member` can also be built by hand from any `FederatedSource`, for example an `Endpoint`
over your own `Transport`.

- **Supported:** OPTIONAL, UNION, MINUS, FILTER with EXISTS, VALUES, BIND, subqueries,
  aggregates, property paths, DISTINCT, ORDER BY, LIMIT, OFFSET, GRAPH, FROM and FROM NAMED.
- **SERVICE** works for members, by their `url`: only this member answers the patterns in it.
  Any other address is `QueryError::Unsupported`, also with SILENT, so a query can't send
  requests to other places.
- **`QueryError::Unsupported`:** LATERAL, SERVICE in an EXISTS, and triple terms in a pattern.
- **Named graphs** with the same name at several sources are one graph. Fragment servers have
  none.
- **Merge as in RDF:** a triple that several sources have counts once. Two sources never
  share a blank node.
- **Blank nodes:** a source names its blank nodes anew in each answer. One node can therefore
  appear under several names in the result. If a query compares blank nodes of two answers,
  such as `?p :address ?a . ?a :city ?c` over several sources, it starts again and first reads
  all matching triples with blank nodes from each source in one answer. Fragment servers and
  endpoints without FILTER can't do that. The query then ends with `QueryError::BlankNode`,
  never with a wrong answer.
- **Failures:** if a source fails, so does the query. `query_partial` goes on without it.

### Go on without the sources that fail

`query_partial(sparql, deadline)` counts a source that fails or comes too late as empty from
then on, and reports what came from each member:

```rust
use sparq_fedclient::Outcome;
use std::time::Duration;

let found = federation.query_partial(sparql, Some(Duration::from_secs(5)))?;
for (member, outcome) in members.iter().zip(&found.outcomes) {
    match outcome {
        Outcome::Failed(error) => println!("{} failed: {error}", member.url),
        Outcome::Late => println!("{} did not answer in time", member.url),
        _ => {}
    }
}
match found.answer {
    Some(answer) if found.is_complete() => show(answer),
    Some(answer) => show_as_incomplete(answer),
    None => println!("Too much is missing for an answer"),
}
```

- Each solution in `answer` also holds with the missing data. More solutions can be missing. A
  variable of an OPTIONAL can lack a value that a missing source has.
- `answer` is `None` if data is missing and could make a solution wrong: aggregates, MINUS,
  NOT EXISTS, ORDER BY with LIMIT, an expression over a variable of an OPTIONAL, and an ASK
  that found nothing.
- One request takes at most half of the time that is left, so that a source that hangs leaves
  time for the others. `StreamOptions::workers` limits how many requests run at once. The
  default is 4. For many small sources, such as 100 Solid pods, set it to their number and leave
  out `probing`, which costs more requests there than it saves.
- A source that refuses the reader's token is `Failed`. A Solid pod that got no token answers
  from its public data, so it is `Answered`.

### Work on a copy of private pods

`sparq-pod-mirror` copies what one reader may read in many Solid pods, with one query for each.
Questions are then answered here, and no pod sees them:

```rust
use sparq_pod_mirror::Mirror;

let mut mirror = Mirror::new(&http); // a SignedHttp with a Storage for each pod
mirror.load(&[("https://alice.example/", "https://alice.example/sparql")]);

let answer = mirror.query("SELECT ?note { ?note <https://schema.org/text> ?text }")?;
for row in answer.found.iter().flat_map(|found| &found.rows) {
    show(&row.values, &row.sources); // the resources behind this solution
}
for (pod, why) in &answer.missing {
    println!("{pod} is missing: {why}");
}
```

- **Rights that end:** before `query` returns, it asks the pods again for the resources behind
  the answer. What the reader may not read any more goes from the copy, and the question is
  answered again. The pod learns the names of these resources and nothing else.
- **Search by words:** `mirror.search("rain dog", 10)` returns the best passages that have all
  words, `search_any` those with at least one, and `rain*` stands for any end. A passage is all
  texts of one subject in one resource, and each hit is a `Passage` with its score. The scores
  are those of one index over the whole copy. The hits' resources are asked for again as with
  `query`.
- **Search by meaning:** `with_embedder(e)` takes any `Embedder` of `sparq-vectors`. Then
  `mirror.nearest("a walk with the dog", 10)?` returns the passages with the closest vectors.
  The first call embeds all texts, each different one once, and later calls only what changed. A
  service behind the embedder learns all texts of the copy.
- **Questions in everyday words:** `mirror.find("who walks a dog in the rain?", 10)?` joins the
  ranks of `search_any` and, if there is an embedder, of `nearest`. `about(&passage)` gives the
  properties of what was found.
- **What follows:** `with_schema(schema)` makes queries find what follows from statements such as
  "each student is a person". See the next section.
- **Queries of others:** `query_with_budget(sparql, &budget)` stops a query that takes too long
  or gets too many rows.
- **Other searches:** `graph()` is a normal `Graph` with one named graph for each resource and
  their union as the default graph. `confirm` runs any search over it and asks for its sources
  again in the same way. An index of your own is out of date when `revision()` has changed.
- **Out of date:** a new or changed resource that is not behind an answer is unknown until the
  next `load`. `refresh` reads single resources again, for example after a notification.
- **Failures:** nothing of a pod stays here if a request to it fails. `answer.found` is then
  `None` in the same cases as with `query_partial`. `load` brings the pod back.
- **Large pods:** `with_max_triples` leaves them out. For about 100 pods, 10,000 is a good limit. Ask
  the others with `Federation`.
- A pod can only name resources below its own storage URL. Otherwise it is left out.

`sparq_fedclient::cite(&graph, sparql)` finds the sources of each solution in any graph whose
default graph is the union of its named graphs. `cite_with_budget` does it with limits.

### Use what classes and properties mean

People describe the same things with different words. A `Schema` of `sparq-pod-mirror` says what
includes what, and queries then find it without a reasoner:

```rust
use sparq_pod_mirror::{Mirror, Schema};

let mut schema = Schema::default();
schema.vocabulary(&foaf, &foaf_document); // the graph behind http://xmlns.com/foaf/0.1/
schema.trust(&my_rules, &rules);          // a mapping that you wrote or chose

let mut mirror = Mirror::new(&http).with_schema(schema);
mirror.load(&pods);
let answer = mirror.query("SELECT ?x { ?x a <http://xmlns.com/foaf/0.1/Agent> }")?;
for axiom in &answer.axioms {
    println!("{} {} {}", axiom.subject, axiom.predicate, axiom.object); // and its source
}
```

- **These statements count:** `rdfs:subClassOf`, `rdfs:subPropertyOf`, `rdfs:domain`,
  `rdfs:range`, `owl:equivalentClass`, `owl:equivalentProperty`, `owl:inverseOf`, and the types
  `owl:SymmetricProperty` and `owl:TransitiveProperty`, between IRIs. All others are ignored,
  such as `owl:sameAs`, functional properties and restrictions.
- **Who may say it:** a statement counts only from where its term is defined. `vocabulary` takes
  those about terms in its namespace, and `resource` those about the resource and its `#` parts.
  The mirror does the latter for each resource of the pods. So no pod can change what the data
  of others means. `trust` takes all, so use it only for what you wrote or chose.
- **`answer.axioms`** has the statements that a solution could be based on. If one comes from a
  pod, that resource is asked for again too. `mirror.uses(&name)` says whether the data has a
  class or property at all.
- **Pods that are not copied:** `schema.rewrite(sparql, |_| true)?.query` is the same query with
  all that follows written into it. Send it to a `Federation`. No pod needs a reasoner. The
  pods then see the names in it.
- **Errors:** `SERVICE`, `LATERAL`, and `a` or `!` inside of a path with `*`, `+` or `?`.

### A conversation about private pods

`sparq-pod-chat` answers questions in everyday words from such a copy, each statement with its
sources. It needs a language model, which you connect through the `Llm` trait of `sparq-nlq`:

```rust
use sparq_pod_chat::Conversation;

let mut talk = Conversation::new(mirror, planner, writer); // two models, or one twice
let reply = talk.ask("Which of my friends like chess?")?;
println!("{reply}"); // the answer, its sources, and which pods are missing
let reply = talk.ask("And who of them lives in Oslo?")?;
for statement in &reply.statements {
    for number in &statement.evidence {
        show(&statement.text, &reply.evidence[number - 1].sources);
    }
}
```

- **The planner** writes searches and SPARQL queries. It learns the questions and the names of
  the classes and properties in the pods, and no text or value from them.
- **The writer** puts what was found into sentences. It learns the questions and this evidence,
  so take a local model if no service should have it. Nothing that it writes starts a search or
  a request.
- **Evidence:** each sentence has to name lines of evidence that exist, or it is left out and
  counted in `reply.unsupported`. The program can't tell whether the line really says so. Show
  `reply.evidence` with the sentence, and show both as plain text, not as Markdown or HTML.
- **Later questions** can use what earlier steps find. The plan names the step, as in
  `VALUES ?x { <step:3> }`, and the step runs again. So what the reader may not read any more is
  in no later answer.
- **Words with a meaning:** if the mirror has a schema, the planner learns which names include
  others, and `reply.axioms` has the statements that were taken into account.
- **Missing pods** are in `reply.missing`. A query that needs all pods, such as a count, then has
  no result and is in `reply.undecided`.
- **Limits:** `with_limits` sets how many hits, lines, characters, rows and seconds a step can
  have. What is left out is counted in `reply.more`.
- **Errors:** a plan that can't be run goes back to the planner once. If the second one fails
  too, or a model gives no answer, `ask` returns an error and the conversation stays as it was.
- Tests need no model: `Llm` is one method that returns a text. See
  `crates/sparq-pod-chat/tests/conversation.rs`.

## Plan the join (bind vs hash)

```rust
use sparq_fedplan::{plan_bgp, PlanOptions, JoinAlgo, JoinNode};

let plan = plan_bgp(&bgp, &selection, &sources, &PlanOptions::default()).unwrap();
let order: Vec<usize> = plan.join_order(); // patterns in join order (left-deep)
let cost: f64 = plan.total_cost;
```

Each binary join is a **bind join** (cost ≈ `L·(req + fan_out)` — probe the right with the
left's bindings; cheap when the left is small and the right selective) or a **hash /
symmetric join** (cost ≈ `R + L` — scan both sides once; cheap when the left is large or
the right unselective). The decision flips as the left intermediate grows past the point
where per-row requests overtake a full scan; tune the round-trip penalty with
`PlanOptions::request_cost`. Star arms (`?s p₁ ?a . ?s p₂ ?b`) use characteristic-set
cardinality (`Σ_{C⊇Q} count(C)·Π avg_mult`) for intermediate sizes, capturing the
predicate correlation an independence product loses.

### Predicate-selectivity-aware non-star cardinality (opt-in, `use_predicate_selectivity`, sq-jsuzr)

By default a connected **non-star** join (e.g. a chain `?s :p ?o . ?o :q ?z`) falls back to a
coarse independence estimate `out = |L|·|R| / max(|L|, |R|)` that approximates the join-key
distinct-value count by the larger leaf cardinality. Setting
`PlanOptions::use_predicate_selectivity = true` instead folds the candidate's *actual*
per-predicate distinct counts — `distinct_subjects` when the join variable sits in the
candidate's subject position, `distinct_objects` when in its object position, summed (union)
over the candidate's retained sources — into the ndv, giving a skew-aware estimate
`out = |L|·|R| / Σ distinct(join-key)`. These are the same VoID stats every `SourceDescriptor`
already carries. When the relevant distinct count is absent (VoID leaves it 0 when unknown), or
the join key is in neither position, it falls back to the identical max-leaf estimate, so it
never fabricates an ndv. **Cost-estimate-only**: this changes the planner's cardinality (hence
its join order and bind-vs-hash choice), but never the *result multiset* — BGP join is
commutative/associative, so any order over the same patterns answers identically. The flag is
**OFF by default** so the prior estimate is preserved byte-for-byte for A/B comparison; star
arms keep using the characteristic-set estimate regardless. Whether the tighter estimate yields
faster plans is a measurable hypothesis to confirm on the canonical perf host (sq-0g6g), not a
claim made here.

## Non-blocking streaming join + spill (`StreamJoin`, sq-vf7q)

The planner's `JoinAlgo::Streaming` choice corresponds to an execution-side operator:
`StreamJoin`, an ANAPSID/XJoin-style **symmetric hash join** over two
incrementally-arriving tuple streams. Feed tuples from either side as federated sub-results
arrive; each `push` returns the results that arrival newly completes — it never blocks on
either input finishing.

```rust
use sparq_fedplan::{StreamJoin, StreamJoinOptions, SpillStore, Tuple, Var, blocking_hash_join};

let opts = StreamJoinOptions { mem_budget_tuples: 100_000, spill_store: SpillStore::TempFile };
let mut join = StreamJoin::new([Var::new("s")], opts);
let _ = join.push_left(Tuple::new([(Var::new("s"), "a".into()), (Var::new("o"), "1".into())]));
let out = join.push_right(Tuple::new([(Var::new("s"), "a".into()), (Var::new("n"), "x".into())]));
assert_eq!(out.len(), 1); // emitted the moment both sides hold key s=a — non-blocking.
```

**Bounded spill.** Memory is capped at `mem_budget_tuples`; when an insert would exceed it,
the largest in-memory join-key partition is spilled to a backing run (a temp file under
`std::env::temp_dir` by default — `std` only, no new dependency; `SpillStore::Memory` is an
in-process simulation for tests). Spilling only relocates tuples; the probe consults both
the live bucket and every spilled run for the key.

**Correctness invariant (load-bearing).** The streamed + spilled result is *multiset-equal*
to `blocking_hash_join(left, right, join_vars)` — same tuples, no loss, no duplication — for
**any** stream interleaving and **any** budget (including one so low every partition spills).
Each matching pair `(l, r)` is emitted exactly once, when the second of the two arrives and
probes the other side (found in memory or a spill run). Proven by the `streamed_equals_*`,
`spill_path_equals_*`, `duplicate_keys_*`, and `emits_before_inputs_exhausted` tests.

The planner picks `Streaming` over plain `Hash` when a hash-class join's combined estimated
inputs `L + R` exceed `PlanOptions::stream_threshold` (default 100 000 rows; set to
`f64::INFINITY` to always use plain hash) — large joins run non-blocking + spillable rather
than materialising a side up front.

## Live adaptive re-planning (opt-in `adaptive-replan` feature, sq-7s4z)

Behind the **off-by-default** `adaptive-replan` cargo feature (which implies `fedplan`), the
crate adds the reactive half of ANAPSID adaptivity: **mid-execution plan switching**. A build
that does not enable the feature compiles **zero** adaptive code (`#[cfg]`-gated out), so the
lean default build and the `fedplan`-only build are byte-unchanged.

`AdaptiveExecutor` models execution as a sequence of **stages** (the left-deep join order)
and holds, at all times, the patterns already joined (the **prefix**) and the patterns still
to join (the **suffix**).

- **Capture** — `RuntimeStats` records the *observed* per-pattern leaf cardinality (real row
  counts the sources returned) and per-source latency, fed in as each stage completes. Latency
  is **EWMA-smoothed per source** (below) so the cost model + trigger track the trend, not the
  last raw sample.
- **Trigger** — at each **stage boundary**, `maybe_replan(&stats)` checks whether a
  *not-yet-executed* pattern's observed cardinality `o` diverges from its estimate `e` past
  `ReplanPolicy::divergence_factor` `k` either way (`o > k·e` or `e > k·o`; default `k = 4`),
  **or** (sq-b51o) a not-yet-executed pattern's slowest source is observed at more than `k×`
  the latency baseline. If so it re-invokes the cost model on the **remaining** patterns with
  the observed cardinalities substituted in (`corrected_selection`) and the join costs
  latency-weighted (below). Source *membership* is never re-pruned — only the order changes —
  so HiBISCuS recall-safety is preserved.
- **Per-source latency weighting (sq-b51o) — a HEURISTIC, not optimal.** A source can be
  *slow* (contended / far / rate-limited) even at exactly its predicted cardinality, so the
  re-planner also folds observed latency into the cost. Each candidate join's cost is scaled by
  `factor = clamp(1 + latency_weight·(s − 1), latency_floor, latency_cap)` where
  `s = slowest_ewma_source_latency / latency_baseline` over the pattern's retained sources.
  A source at baseline — **or with no observation** — yields `factor = 1.0`, so a re-plan with
  no latency data is byte-identical to the cardinality-only planner; a 2×-slow source costs
  1.5× at the default `latency_weight = 0.5`, with `latency_cap` (4.0) bounding any one
  outlier. The constants (`latency_weight 0.5`, `latency_baseline 100`, `latency_floor 0.5`,
  `latency_cap 4.0`) are **hand-tuned, not derived** — a deliberately gentle *bias* toward
  faster sources / deferring a slow one, **not** a claim to compute the latency-optimal plan.
  Latency enters only the *cost* term (and the suffix-selection score), **never** the output
  cardinality, so results are unchanged. `latency_weight = 0` disables it.
- **Per-source vs slowest-arm aggregation (sq-s5kd) — opt-in, default unchanged.** How a
  multi-source pattern's per-source latencies fold into its single cost factor is now a policy
  knob, `ReplanPolicy::latency_aggregation`: `LatencyAggregation::SlowestArm` (default — the
  sq-b51o bottleneck model above, bit-identical for existing callers) or
  `LatencyAggregation::CardinalityWeighted` — each retained source's latency runs through the
  same `factor` formula individually and the pattern is charged the **cardinality-weighted
  mean** of the per-source factors (an *expected-work* model: a tiny slow arm no longer
  dominates a huge fast arm's pattern; plain mean when every retained cardinality is 0). An
  unobserved source still contributes `1.0`, so with no observations both modes are exactly
  neutral, and single-source patterns are mode-independent. The re-plan *trigger* stays
  slowest-arm under both modes (its job is to detect a pathologically slow arm; the weighted
  cost + hysteresis then decide adoption). Which model wins is workload-dependent
  (parallel-fetch unions really are bottlenecked; sequential/bind-join work is proportional) —
  the MECHANISM ships un-tuned for the federation bench harness to compare.
- **Latency EWMA smoothing (sq-b51o follow-up) — a HEURISTIC α, not optimal.** The cost factor
  and the trigger read a per-source **exponentially-weighted moving average**, not the single
  last sample: `record_source_latency` folds each sample in as `ewma = α·observed + (1−α)·prev`
  (first sample seeds it), with α = `RuntimeStats::latency_alpha`, default
  `DEFAULT_LATENCY_ALPHA = 0.3` — a **hand-picked** factor (latest 30% / history 70%), *not*
  workload-derived. This is the cleaner anti-thrash than a bare last-sample-plus-clamp: a
  **single transient spike** does not move the average over the trigger band, but a **sustained**
  shift converges past it in a few samples. The `latency_floor`/`latency_cap` clamp is kept as a
  **final guard**. `RuntimeStats::with_latency_alpha(α)` overrides (α = 1.0 ⇒ un-smoothed
  last-sample behaviour); higher α = faster-tracking/twitchier, lower α = calmer/laggier.
- **EWMA refinements (sq-3xkz) — per-source α, time-aware decay, eviction — all opt-in,
  default-off.** Three knobs sharpen the EWMA when a `RuntimeStats` is reused across queries;
  each defaults to off so the default path is byte-identical to the single-global-α EWMA above.
  - **Per-source adaptive α.** `RuntimeStats::set_source_alpha(source, α)` /
    `with_source_alpha` gives a source its own smoothing rate; `latency_alpha` is the *fallback*
    and `effective_alpha(source)` resolves the override-else-global α. An **empty** override map
    ⇒ every source uses the global α ⇒ the prior behaviour reproduced. This ships the MECHANISM
    + a sensible default; choosing a *good* per-source α needs a real federated workload, so that
    **tuning is deferred** — no α value is claimed optimal.
  - **Time-aware decay.** The plain EWMA equal-weights samples regardless of the gap between
    them; `record_source_latency_after(source, latency, elapsed)` with a half-life set
    (`set_decay_half_life` / `with_decay_half_life`) inflates the effective α toward `1.0` as the
    elapsed gap grows past the half-life (`α_eff = α₀ + (1−α₀)·(1 − 0.5^(Δt/half_life))`), so a
    fresh sample after a long idle gap is trusted more and stale history decays toward the prior.
    The elapsed gap is **passed in** (the logical clock is injectable, never read internally), so
    the decay is deterministic + testable. No half-life ⇒ folds at the plain α (back-compat).
  - **Staleness / eviction.** `evict_stale(max_age)` drops every source whose `source_age`
    (`clock − last_seen`, on the same injectable logical clock) exceeds the threshold (strictly
    greater; equal is kept), returning the count evicted — so a stale latency stops biasing a
    long-lived store. `advance_clock(elapsed)` ages entries without recording a sample.
- **Hysteresis** — the re-planned suffix is adopted **only** if its estimated remaining cost
  (cardinality- **and** latency-weighted) beats the current suffix's by more than
  `ReplanPolicy::improvement_margin` (default 10%), with a hard `max_replans` budget
  (default 8). Stable-but-noisy stats — **including jittery latency** — never thrash;
  `maybe_replan` returns `ReplanOutcome::{NoDivergence, KeptWithinHysteresis, Switched,
  BudgetExhausted}`.

**Soundness boundary (load-bearing).** Re-planning reorders only the not-yet-started
**suffix** — it is **NOT** a mid-operator swap (an in-flight join is never torn down). A BGP
answer is the natural join of the per-pattern solution multisets, which is **commutative and
associative**: any order over the same patterns yields the **same** result multiset, and the
already-produced prefix is carried across the switch unchanged (no binding lost or
duplicated). The latency weighting does **not** move this boundary — it touches only
cost/ordering, never the output cardinality or the pattern set, so a latency-driven reorder is
the same kind of pure suffix permutation; the EWMA smoothing changes only *when* the latency
path fires, never this boundary — re-planning stays a sub-query / **stage-boundary** reorder,
never mid-operator. Proven by `adaptive::tests::replan_result_equals_static`
(cardinality-driven), `latency_replan_result_equals_static` (latency-driven) and
`ewma_replan_result_equals_static` (EWMA-smoothed-latency-driven) — each genuinely flips the
order yet yields the identical multiset to the static plan — plus an exhaustive
all-permutations order-independence test.

## The federation CLIENT that consumes this planner (`sparq-fedclient`, sq-dnko)

`sparq-fedplan` plans over supplied descriptors. Its consumer is a separate opt-in crate,
**`sparq-fedclient`** (epic **sq-dnko** / sq-3183, architecture `research/federation-client-design.md`):
the streaming federation **client** that discovers each remote source's capability, lowers
a query BGP into this crate's `Bgp`, calls `select_sources` + `plan_bgp`, interprets the
resulting `JoinTree` into physical operators (Bind → VALUES bind-join, Hash/Streaming →
the `StreamJoin` above, Local → `sparq-engine` eval), and streams results back. It REUSES
this planner and the engine's `service` SRJ transport + SSRF guard; the dependency arrow
points one-way *into* the engine.

`sparq-fedclient` started as the Phase-0 skeleton (`sq-s1uy`) — the public module layout
(`source` / `discovery` / `planner` / `pushdown` / `operators` / `stream`) behind a
default-OFF `fedclient` feature, plus the load-bearing dependency-boundary proof
(`sparq-core`/`sparq-engine` have no edge to it, enforced by
`scripts/fedclient-boundary-guard.sh` + `crates/sparq-fedclient/tests/boundary.rs`). Landed
since:

- **Phase 1 discovery** (`sq-nfxl`) — Service-Description parser + VoID/`scs:` reuse + an
  SSRF-guarded fetch seam + ASK-probe fallback → a `Capability` (+ optional
  `SourceDescriptor` for *this* planner). The `Capability` also reads the SPARQL 1.2 SD
  `sd:supportedVersion <sparql:version-*>` advertisement (`sq-ym6kf`, consuming the server side
  `sq-2msb` emits) into `sparql_versions: Vec<SparqlLanguageVersion>`, so a 1.2-aware client can
  detect full-1.2 (triple-term / `dir`-lang) support via `Capability::advertises_full_sparql_1_2()`
  **without probing**. Honest boundary: an empty set means the source published no
  `sd:supportedVersion` ⇒ version posture **UNKNOWN** (older endpoints predate the term), not
  unsupported — distinguish the two with `Capability::advertises_sparql_versions()`.
- **Phase 2 source abstraction** (`sq-rsxf`) — the `Endpoint` adapter over the engine's
  transport seam behind a default-deny SSRF guard.
  - **Port-scoped allowlist entries** (`sq-vbnyc`, follow-up to the engine's `sq-a7jw4`):
    `source::EgressGuard`'s host allowlist now accepts a **port-scoped** entry (`127.0.0.1:8053`,
    `[::1]:8080`, `.example.org:443`) that re-opens a private host on THAT exact port only —
    strictly narrower than a bare host-level entry, which still re-opens every port (backward
    compatible). The dialled port (the authority's `:port` or the scheme default) is the port
    vetted, so a `host:port` entry never widens. The fedclient guard delegates the per-entry
    decision to the engine's shared `sparq_engine::allowlist_entry_permits` (and
    `allowlist_entry_host_matches` for the host-level "is this host on the list at all" query), so
    the **fedclient guard and the engine SERVICE guard decide every host:port case identically**
    — one source of truth, no divergent copy of the parsing (port-0/overflow/IPv6-bracket/
    trailing-colon all fail-CLOSED). The address classifier is shared the same way:
    `sparq_fedclient::is_forbidden_ip` and `discovery::is_forbidden_ip` re-export
    `sparq_engine::is_forbidden_ip`, and remote SPARQL-Results-JSON bodies parse through
    the engine's streaming SERVICE reader `sparq_engine::parse_srj_into` (rows handed to a
    `sparq_engine::RowSink` closure; `sparq_fedclient::parse_srj` collects them into a
    `Relation`), so terms decode through the same `sparq_engine::srj_term`. The same port-scoping flows through `EgressGuard::check_addr`
    / `check_endpoint` and all three native ureq SSRF resolvers (`HttpTransport` /
    `HttpFragmentTransport` / discovery `HttpFetcher`). There is no wildcard port and no global
    bypass; default-deny stays default-deny. These agents ignore `HTTP_PROXY` / `HTTPS_PROXY` /
    `ALL_PROXY`, so the vetted address is always the dialled one. Use `EgressGuard::is_allowed_port(host, port)` for the
    port-precise check.
- **Phase 3 planner bridge + single-source interpreter** (`sq-j27p`) — the consumer of THIS
  planner's `JoinTree`. The plan speaks pattern/source **indices** only (no endpoint-URL
  mapping — the Phase-0 finding); `sparq_fedclient::SourceResolver` is the **index → adapter
  resolution layer** that maps a plan `pattern: usize` → `TriplePattern` and a `source: usize`
  → a source adapter (the resolver requires the `descriptors`/`adapters` slices to be in the
  same order, and range-checks every lookup). `lower_leaf` lowers one BGP pattern to a
  single-pattern `SELECT` and returns `Result<SubQuery, RenderError>`: each position is
  rendered strictly as one SPARQL term (a `VARNAME` variable, an IRI with no character
  `IRIREF` forbids, a pre-rendered `"…"` literal that parses as exactly one SPARQL literal and is
  re-serialised, or a bare value as an escaped string; literals are written with `ECHAR` escapes
  only, and one whose value an endpoint's `\u`/`\U` preprocessing would change is refused), and anything else is a
  `RenderError` (`InterpError::Render` in the interpreters, `None` from `push_group`) so
  nothing is sent; `materialize_single_source` walks the `JoinTree`, fetches each
  leaf's SRJ through the Phase-2 adapter, parses it, and natural-joins in the plan's join
  order. The load-bearing property — the materialised federated result **equals** local
  `sparq-engine` evaluation of the same query (`solutions_equal` bag comparison) — is driven
  end-to-end in `tests/planner_result_equals_local_eval.rs` (in-memory `Transport` double)
  **and, over a REAL in-process `sparq-server` loopback on `127.0.0.1:0`, in
  `tests/endpoint_loopback_result_equals_local.rs`** (`sq-my8wd.2`): the latter closes the
  honest gap that the equivalence tests otherwise only exercise the in-memory seam (the SRJ
  HTTP round-trip + the on-the-wire SSRF guard are never touched), and asserts the load-bearing
  egress invariant **non-vacuously** — a sibling *default-deny* `Endpoint` against the *same*
  live loopback host is `FedError::EgressRefused` while the per-endpoint-allowlisted one
  reaches the server, so the refusal cannot be a "server is down" artifact; `discovery` is
  driven the same way (allowlisted `HttpFetcher` reaches it via the ASK-probe fallback, a
  default-deny one is refused). The fedclient guard is owned per-endpoint (no process-global to
  widen), so the allowlist granted to one endpoint never leaks to another. `materialize_single_source` is
  single-source + blocking (its streaming counterpart is Phase 5 below); a leaf the planner
  retained >1 source for fails closed with `InterpError::MultiSource`. To fan such a leaf out
  as a per-source UNION use `materialize_multi_source` / `stream_multi_source` (bead `sq-7yf0`,
  below) — the opt-in multi-source entry points that never return `MultiSource`. A blank node
  label means nothing outside its answer. So blank nodes of different sources never join, and
  two patterns that meet in a blank node of one source are refused with `FedError::Unsupported`.
- **Phase 4 capability-aware pushdown** (`sq-7byx`) — the `pushdown` module decides the most
  precise sub-query each source is asked. `exclusive_groups(selection, bgp)` derives the FedX
  **exclusive groups** (maximal connected sub-patterns whose only retained source is one
  member — exactly-one-source, same-source, share-a-variable, via union-find); a cross-source
  or zero-source pattern is excluded. `push_group(...)` builds the **maximal sub-algebra** per
  group: projection trimmed to the join + output vars, the variable-bearing FILTER conjuncts the source's
  `FilterClass` covers AND that pass the common-variable check AND whose `Filter::expr` text
  parses as exactly one SPARQL expression over only the conjunct's declared `vars` with no
  `EXISTS` or `\u`/`\U` code-point escape (anything else stays a local filter, whose
  variables the group then all stay projected), `ORDER`/`LIMIT` when the capability allows (`LIMIT`
  only when no conjunct stays local). Variable-free conjuncts and conjuncts containing `RAND`,
  `UUID`, `STRUUID`, `BNODE` or `NOW` stay local. `ORDER BY` uses `OrderKey { var, descending }`
  (`OrderKey::asc`/`desc`). An invalid `VARNAME` makes `push_group` return `None`.
  A full endpoint gets the whole group as one multi-pattern `SELECT`. A
  fragment source answers one pattern only (no collapse, no filter pushed — honest about a
  fragment server's access unit). `common_variable_check(filter, group_vars)` is the **exact**
  check Comunica omits (#834/#609): push a conjunct only when *every* variable it references is
  bound by the group. `render_values_block(vars, &[Vec<Term>])` / `bind_block_size` are the
  cross-group bind-join block primitive (each cell goes through the same strict term renderer;
  a variable cell, a row whose length differs from `vars`, or a bad variable name is a
  `RenderError`; VALUES for endpoints — `DEFAULT_BIND_BLOCK`; `maxMpR` for brTPF; none for
  plain TPF), mirroring the same-named helpers in the `sparq-engine-service` crate's `service`
  module (the SERVICE transport the engine's `service` feature pulls in). Pushdown only ever
  **narrows** a source's result, so it is correctness-preserving; the FILTER model is light
  (the parsed-query FILTER algebra wiring is Phase 5).
- The [execution reference](references/execution.md) covers streaming joins,
  multi-source fan-out, credentials for private sources (`SignedHttp`), TPF and brTPF
  transports, the wire codec and adaptive plans.

**Test-quality note — the mutation ratchet is measured features-ON (`sq-3dyje.6`).** The whole
`sparq-fedclient` surface (and every test file) is `#[cfg(feature = "fedclient")]`-gated, so
`cargo-mutants` MUST run it with `--features fedclient,fedclient-adaptive` — a features-off run
builds an EMPTY crate and reports every mutant as a spurious survivor (the same per-crate quirk
`.github/workflows/ci.yml` applies to `sparq-canon`'s `rdf12-triple-terms` and `sparq-prov`'s
`reason`). The feature-on suite pins EXACT observable values — rendered pushdown sub-queries,
error-variant `Display` strings, SRJ/Service-Description parse outputs, both SSRF
`is_forbidden_ip` boundary tables, and native-transport observables driven over a raw in-process
loopback TCP server (a configured timeout actually bounds a stalled request; a >3 MiB body
round-trips under the real byte cap) — so a mutated return value is *caught*, not merely
executed. A small residue of genuinely-**equivalent** mutants remains and is documented rather
than papered over: in `wire.rs` the `|`↔`^` bit-op mutations are all equivalent — the header /
`read_varint` flag-set `|=`→`^=` (each distinct flag bit is set at most once from a zero start /
LEB128 groups occupy non-overlapping shift windows) and the `write_varint` continuation-bit
`byte | 0x80`→`byte ^ 0x80` (`byte` is masked to `& 0x7f`, so bit 7 is provably clear), so
XOR ≡ OR on every reachable input; `EgressGuard::deny_private`→`Default::default()` is
equivalent because the struct derives `Default` and `deny_private` constructs exactly the empty
allowlist the default does (its own doc says "Equivalent to `EgressGuard::default`"); the
`exclusive_groups` union-find inner-loop bound `(i + 1)..n`→`(i * 1)..n` is equivalent (the extra
`j == i` iteration does an idempotent self-union — same source, self-shares-var, `union(i,i)` is a
no-op — so the group set is unchanged); and the `push_group` SubQuery-`project`-FIELD
`&&`→`||` (line ~486) is equivalent because both branches yield an empty `Vec` in the only case
they differ (`output_vars` empty ⇒ `project` empty). The `proj_clause` `&&` (line ~449) is NOT
equivalent — it is killed by `push_group_projection_clause_by_output_var_membership`. Finally the
`ScatterPool` `Drop::drop`→`()` is equivalent: after any drop body Rust drops the struct's fields,
and the `tx: Option<SyncSender>` field-drop closes the channel exactly as the explicit
`self.tx.take()` does, so detached workers still exit (the un-joined `JoinHandle`s make drop order
unobservable). (`ScatterPool::join`→`()` is a DIFFERENT method and is NOT equivalent — its
blocking drain is killed by `scatter_pool_join_blocks_until_all_jobs_complete`.) These
equivalents are noted, not asserted on — a test that "kills" an equivalent mutant would be vacuous.

**Test-quality note — the mutation ratchet for `sparq-fedplan` is measured features-ON (`sq-3dyje.7`).** The entire `sparq-fedplan` surface (and every `#[cfg(test)]` block) is `#[cfg(feature = "fedplan")]`-gated, so `cargo-mutants` MUST run with `--features fedplan,adaptive-replan` — a features-off run builds an empty crate and every mutant trivially survives (the committed 534-surviving / 0-caught baseline was this feature-OFF artefact, mirroring the `sparq-fedclient` / `sparq-canon` / `sparq-prov` quirk). Six externally-authored tests in `crates/sparq-fedplan/tests/mutation_kill_assertions.rs` pin additional observable decisions: `plan_bgp` refuses an empty BGP with a non-empty selection slice (`pattern.rs:114`); `diverges()` requires STRICTLY greater than `k × estimate` in both directions — `o == k*e` and `e == k*o.max(1)` do NOT trigger (two `>=` mutants killed via `AdaptiveExecutor::maybe_replan` on a 3-arm star BGP after one `advance()`, ensuring `remaining.len() >= 2` so the short-circuit guard is not hit); `evict_stale(0.0)` evicts sources with age > 0 without short-circuiting (`< 0.0` guard fires only for negative max_age, killed by `<= 0.0` mutant); and `iri_eq` correctly excludes non-`scs:CharacteristicSet` rdf:type triples from the char-set classification (`descriptor.rs:431`, killed by `→ true` mutant). The spill budget and victim choice of `StreamJoin`, the key and spill-line formats, and the greedy order, hysteresis and re-plan budget of the planners are pinned in the modules' own tests. Loops that take one step per pattern are counted `for` loops, so a wrong step cannot make them endless. One known equivalent mutant is left: `cand < *bp` → `cand <= *bp` in `plan_suffix_greedy`, where the two indices are never equal. Run a sweep under a memory limit (`ulimit -d`, as the nightly job does): a mutant of `AdaptiveExecutor::advance` can make a caller's loop allocate without end.

## In the browser

`crates/sparq-fedplan-wasm` compiles `select_sources` + `plan_bgp` to a separate WebAssembly
bundle with one stateless call, `FederationPlanner.explain(requestJson)`. It takes declared
descriptors, triple patterns and plan options as JSON, and returns the selection and the join
plan as JSON. It never contacts an endpoint or executes a plan. Its
[README](../../crates/sparq-fedplan-wasm/README.md) lists the fields and limits; the federation
demo on the site's `/capabilities` page runs it. Build it with `npm run build:fedplan-wasm` in
`js/`.

The workbench uses [`sparq-fedclient-wasm`](../../crates/sparq-fedclient-wasm/README.md).
Build it with `npm run build:fedclient-wasm` in `js/`. Call
`JSON.parse(plan(JSON.stringify({ sources, query })))`. Each source supplies `url`,
`interface` (`sparql`, `brtpf` or `tpf`) and optionally `maxBindings` for brTPF,
`serviceDescription` and `void` as RDF strings. `discovery::discover` reads a `MapFetcher`.
`sparq_fedclient::select::Select::parse` accepts SELECT over one BGP with FILTERs,
ORDER BY and LIMIT. Its `select` retains sources without partitions and `requests`
uses `push_group` for exclusive groups. The result lists kept and pruned sources,
estimated joins, requests and filter placement. Missing counts and dependent joins use
`null` for unknown rows and costs, shown as **No statistics**. TPF and brTPF use one pattern per
request. Only **Read descriptors** contacts an endpoint. Planning never runs the query.

## Deferred (NOT here)

**Mid-*operator* adaptivity** (tearing down a join while it is producing output and resuming
its half-built hash tables under a new algorithm) and **live source failover** (switching to
a replica mid-stage when a source goes dark — observed latency now *biases the join order*
toward faster sources, but hard failover needs the live multi-source execution layer this pure
crate does not own) are out of scope. Filed as roadmap beads under epic **sq-3183**.

sq-a35t / sq-vf7q / sq-7s4z / sq-b51o / sq-7byx — flag for Fable re-review.
