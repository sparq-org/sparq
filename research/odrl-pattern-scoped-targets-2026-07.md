# Pattern-scoped ODRL targets — sub-named-graph (triple-pattern) result masking

Status: **implemented behind the off-by-default `pattern-scope` feature**: masking (§3),
ODRL rules targeting pattern assets (§5, issue #2730) and the replica cache (§6, issue #3054)
and updates by a session that sees or may change part of a graph (§8, issue #3053).
Began as spike `sq-lrtc3.3` (epic `sq-lrtc3`,
maintainer invariant "an ODRL policy over (requester, action, target=graph|**pattern**)
gates the query"). Companion records: [`solid-access-control-design.md`](solid-access-control-design.md)
(the WAC/ACP substrate + the DatasetView enforcement architecture this record must stay
consistent with), [`trust-graph-authorisation-2026-07.md`](trust-graph-authorisation-2026-07.md)
(the fail-closed enforcement law), `crates/sparq-solid/src/odrl_bridge.rs` (the
graph-granular ODRL→`<urn:sparq:auth>` bridge this extends).

<!-- [FABLE-5] 🤖 SPARQ agent. Design-first spike: the decision in §3 is prototyped
behind the OFF-by-default `pattern-scope` feature of sparq-solid. -->

> **Honest scope.** This is a *clear-path* authorisation mechanism (no cryptographic
> guarantee is claimed anywhere in it), and library-level: no HTTP surface uses it yet.
> No performance numbers appear in this record; the measured envelope
> lives in `bench/pattern-scope/` (work-box numbers, non-canonical).

## 0. Problem

Enforcement granularity today is the **named graph**: `PodStore::view_for` builds a
`DatasetView` (an O(1) graph-NAME allowlist installed thread-locally in the engine —
`crates/sparq-engine/src/exec.rs` `mod view`), and the ODRL bridge materializes
`party auth:<mode> <graphIri>` grants consumed at that granularity
(`odrl_bridge.rs::materialize_policy` → `AuthIndex::accessible`). An ODRL target is a
bare asset IRI (`sparq_policy::model::Rule::target: Option<String>`), optionally
resolved through `odrl:AssetCollection` membership — still to a whole graph.

The maintainer invariant names `target = pattern` too: *"share my address book except
phone numbers"*, *"grant the researcher the trial results but not the participant
identifiers"* — a permission or prohibition whose target is a **subset of a graph
described by a triple pattern**. The result set the requester can observe must behave
**exactly as if the masked triples were physically absent** — under every construct.

### The leakage bar (what "fail-closed" means here)

A masked triple must not be observable through ANY of:

| Channel | Attack shape |
|---|---|
| SELECT rows | the triple's bindings appear |
| `EXISTS` / `NOT EXISTS` / `MINUS` | a boolean flips because the masked triple matched inside the sub-pattern (cf. the `sq-7d3dj.30.11` EXISTS re-entry lesson: EXISTS is evaluated on re-entrant paths that bypass naive result-side hooks) |
| `OPTIONAL` | a row binds vs stays unbound |
| Aggregates / `COUNT` | a count differs from the count over the physically-reduced dataset — a **counting side-channel** even when no masked binding is projected |
| ASK / result cardinality / `GRAPH ?g` enumeration | satisfiability or graph-name visibility differs from the physically-reduced dataset |

The only defensible definition is **oracle equivalence**: for every query Q,
`eval(masked(D), Q) = eval(D ∖ masked-triples, Q)`. Anything weaker invites a
construct-by-construct audit that has to be re-done for every new engine fast path.

## 1. Options considered

### A. In-line per-triple scan filter (engine-level DatasetView extension) — REJECTED for v1

Extend the engine's thread-local view state with per-graph triple-pattern sets consulted
during scans. Survey of the actual scan surface (2026-07-11, `origin/main`):

* The only universal row choke point is `TripleStore::scan_with` (`sparq-core/src/store.rs`);
  above it, `sparq-engine/src/exec.rs` has **~15 distinct id-level scan entry points**
  that bypass the common `scan_to_bindings` materializer (streaming JSON emit, DISTINCT
  skip-scans, anchor/semijoin probes, WCOJ trie build, bind-join, property paths).
* The COUNT/ASK fast paths (`count_pushdown`, `try_count`) answer from
  `TripleStore::estimate` — **pure index-range arithmetic that iterates no rows at
  all**. A row-level filter is silently ignored there; every such path must ALSO be
  detected and defeated (as `single_pattern_scan_json_emit` already does for the
  graph-level view and the `zk` recorder).

This is exactly the *"per-quad-pattern rules evaluated in-line"* (GraphDB-FGAC-shaped)
cost model that `solid-access-control-design.md` **deliberately rejected** — and it
re-taxes every future fast path with a soundness obligation: miss one entry point (or
one `estimate()` shortcut) and the miss is a **silent leak**, not a test failure. The
`sq-7d3dj.30.11` review history shows how subtle same-thread re-entry (EXISTS) makes
per-scan thread-local state. Kept on the table only as a **v2 performance path**
(§6) if the materialization cost measured in `bench/pattern-scope/` ever dominates a
real workload — it would then be built as an engine feature with a differential
oracle harness fuzzing every fast path.

### B. Algebra rewrite (inject guards into the query) — REJECTED

Rewrite the incoming query so every triple-pattern access to a scoped graph carries a
guard (a `FILTER NOT EXISTS`-style exclusion or an injected values-restriction).
Rejected because the rewrite must cover **every triple-touching construct** — property
paths (whose expansion is engine-internal), `EXISTS` sub-patterns, `GRAPH ?g`,
`SERVICE`-less federation later, and every construct SPARQL grows — and must survive
the optimizer's rewrites underneath it. A missed construct is again a silent leak.
Guards also do not compose with negative conditions (`NOT EXISTS`/`MINUS`): excluding
masked rows from the *outer* pattern does not stop a masked triple satisfying an
*inner* negation and flipping the outer row set. The prior art the estate already
follows (`query_as_rewrite`, the v1 `FROM NAMED` injection) rewrites only the
**dataset clause**, not patterns — that discipline ("the rewrite stays trivial because
policy ran at materialization time") is a load-bearing commitment of
`solid-access-control-design.md`.

### C. Post-eval row masking — REJECTED (unsound by construction)

Filter result rows after evaluation. `EXISTS`, `MINUS`, `OPTIONAL` and every aggregate
are computed **over the unmasked data before the filter runs**: a COUNT includes masked
rows, an EXISTS flips on masked triples. This fails the leakage bar definitionally —
listed only because it is the tempting-cheap option a future reader might reach for.

### D. Masked-subgraph materialization — **CHOSEN**

A pattern target denotes a **derived sub-graph asset**: the sub-graph of source graph
`g` visible under a scope (allow-patterns minus deny-patterns). Enforcement
materializes that sub-graph as a physical `Graph` replica and substitutes it for `g`
in the dataset the engine evaluates; the graph-granular machinery (the DatasetView
allowlist, the `∪ allow ∖ ∪ deny` walk, `wrap_read` default-graph semantics) is
**unchanged and unaware** that masking happened.

* **Sound by construction**: the evaluated dataset *is* the oracle dataset
  (`D ∖ masked-triples`) — OPTIONAL/EXISTS/MINUS/aggregates/COUNT/ASK equivalence is
  an identity, not an audit obligation. New engine fast paths inherit soundness for
  free. (The differential test in
  `crates/sparq-solid/tests/pattern_scope.rs` still exists — it pins the *pattern
  semantics* and the *assembly*, the two places a bug can now live.)
* **Preserves every prior design commitment**: graph-granularity enforcement,
  materialize-then-restrict, restriction-composes-never-widens, D1 triples-native
  grants (§5), fail-closed absence-of-grant.
* **Zero engine/core changes**: the prototype is a new fully-`#[cfg]`-gated module in
  `sparq-solid` using only public `sparq-core`/`sparq-engine` APIs. Feature-OFF builds
  of every crate are byte-identical (no always-compiled file is touched).
* **Cost model is explicit and measurable**: O(|source graph|) decode+rebuild per
  (scoped graph × distinct scope), paid at **scope-application time**, not per query
  row. The prototype's `ScopedDataset` is the cache unit: build once per
  (session-scope fingerprint), query many times. §6 gives the production caching path.

## 2. Semantics

### 2.1 Scope algebra

A **scope pattern** is `(s?, p?, o?)` — each component a concrete term or a wildcard
(no join variables in v1; a pattern is a per-triple predicate, so scope checking is
O(1) per triple and the masked sub-graph is well-defined without evaluation order).
A **graph scope** is `{allow: [pattern…], deny: [pattern…]}`; a triple is visible iff
it matches ≥1 allow pattern AND 0 deny patterns. **Deny overrides allow** at equal
rank, mirroring the ODRL conflict strategy the estate already implements. The empty
allow list yields the empty sub-graph (fail-closed: an empty scope grants nothing).

* Permission targeting a pattern asset ⇒ `allow = [patterns], deny = []`.
* Prohibition carving a hole in a granted graph ⇒ `allow = [any], deny = [patterns]`.
* Both rule kinds on one graph compose in one scope (allow from permissions, deny from
  prohibitions) — the same deny-overrides walk as the graph level, one level down.

### 2.2 Composition with the graph level (never widens, session path)

`PodStore::scoped_dataset(session, mode, scopes)` composes as **refinement only**: a
masked replica is included for graph `g` iff `g` is in the session's graph-level
accessible set AND `scopes` carries an entry for `g`; accessible graphs without a
scope entry are included whole; graphs outside the accessible set are ABSENT no matter
what `scopes` says. So the session path can only shrink what the graph level granted —
the "restriction composes, never widens" invariant holds *per layer*. A pattern
permission in an attached policy (§5) is what legitimately grants a slice of an otherwise
un-granted graph; the caller's scopes then only narrow that slice. `masked_dataset` is the
primitive for a caller that has run deny-overrides itself and supplies the complete final
visibility decision.

### 2.3 Indistinguishability of masked-empty and absent

A graph whose mask evaluates to the empty sub-graph is **omitted from the assembled
dataset entirely** (not included as an empty named graph): `GRAPH <g> {}`'s unit-row
semantics and `GRAPH ?g` enumeration must not reveal that a name *exists but is fully
masked* — the same property the graph-level view pins ("a non-visible graph is
indistinguishable from an absent one"). This is about queries: the `WHERE` of an update may
read such a graph, and finds it empty (§8.4).

Rows without an `ORDER BY` come out in the order of the dictionary's ids. A replica therefore
numbers its terms in their own order, so that this order, and what `LIMIT` or `SAMPLE` picks,
depends on the visible triples alone.

### 2.4 Updates

A session that sees part of a graph, or may change part of it, changes it triple by triple:
design and rules in §8.

## 3. Masking primitives (feature `pattern-scope`, OFF by default)

`crates/sparq-solid/src/pattern_scope.rs`, `#[cfg(feature = "pattern-scope")]`:

| Surface | Contract |
|---|---|
| `ScopePattern` (`new`/`any`/`matches`) | per-triple predicate; `None` = wildcard |
| `GraphScope` (`allow_only`/`deny_within`/`visible`) | §2.1 algebra, fail-closed empty-allow |
| `masked_graph(&Graph, &GraphScope) -> Graph` | match on ids → copy what is visible (fresh dict, public APIs only) |
| `masked_dataset(&Graph, &FxHashMap<Term, GraphScope>) -> Graph` | explicit-decision assembly (§2.2), empty default graph, omit-empty (§2.3) |
| `PodStore::scoped_dataset(&self, &Session, Mode, &FxHashMap<Term, GraphScope>) -> ScopedDataset` | the session's masked dataset: attached pattern rules (§5), refined by the caller's scopes (§2.2) |
| `ScopedDataset::{view, query, query_json, ask}` | same `wrap_read` rewrite + `DatasetView{default: Empty}` path as `query_as` — identical default-graph semantics |

Differential acceptance test (`tests/pattern_scope.rs`): a query battery — SELECT,
OPTIONAL, EXISTS, NOT EXISTS, MINUS, COUNT/GROUP BY aggregates, ASK, `GRAPH ?g`
enumeration, property path — asserting `scoped == oracle` (a `PodStore` loaded from
the source dataset with the masked lines physically deleted) row-for-row, AND
`scoped != unmasked` on the same battery (non-vacuity: a no-op mask flips the test
red). Fail-closed unit tests: empty-allow ⇒ absent graph; deny-overrides-allow;
scope on a non-accessible graph does not widen; fully-masked ⇒ indistinguishable from
absent.

## 4. Measured overhead envelope

`bench/pattern-scope/` (JSON, work-box, **non-canonical** — canonical numbers are
EC2-gated per the benchmarking discipline). Driver:
`cargo run -p sparq-solid --features pattern-scope --release --example pattern_scope_bench`.
Dimensions measured, each at several graph sizes:

1. **Scope-application cost** — `scoped_dataset` build time vs source size (the
   O(|graph|) rebuild this design pays instead of per-row filtering).
2. **Per-query overhead** — query latency over a `ScopedDataset` vs the same query
   via plain `query_as` on an equivalently-sized store (expected ≈0: after assembly
   the engine sees an ordinary dataset), vs the oracle store (expected =, it is the
   same dataset).
3. **Amortization** — queries needed for build-once/query-many to beat a
   hypothetical per-query rebuild (informs the §6 cache priority).

## 5. ODRL rules on pattern assets (feature `odrl-bridge` too)

```turtle
@prefix sparq: <https://sparq.dev/ns/odrl-pattern-profile#> .

<urn:ex:asset:phones> a sparq:PatternAsset ;
    sparq:sourceGraph <https://pod.ex/contacts> ;                  # exactly one
    sparq:pattern [ sparq:predicate <https://ex.dev/ns#phone> ] .  # ≥1; absent component = wildcard
```

`odrl:target` naming the asset on a **permission** gives allow-patterns over
`sourceGraph`; on a **prohibition**, deny-patterns carved out of whatever else is granted
there, by WAC, ACP or another policy. Deny overrides allow (§2.1).

### 5.1 Decision: evaluated per request, no `auth:PatternGrant` nodes

The first version of this section materialized each rule as an `auth:PatternGrant` node in
`<urn:sparq:auth>`, read back by `AuthIndex`. The policy layer has since moved (#6759, #6941, #7015):
a stored grant now needs a decision that cannot change (`Permit::lasting()`:
one named party, no constraint, no prohibition in the policy), and everything else is
evaluated per request from policies attached to the store (`attach_odrl_policy`). Pattern
targets belong on the second path, and the nodes are not needed:

* A pattern **prohibition** is the main use, and prohibitions must be asked per request: a
  party constraint or time window baked into a stored node goes stale in the direction
  that leaks.
* A node in the view that grants *part* of a graph is a new kind of fact. Every consumer
  of the view that did not know it (a query over `<urn:sparq:auth>`, the reasoner rules,
  a server caching decisions) would read it as nothing or as the whole graph.
* On the request path there is one gate that every authorizing entry point goes through,
  so one check there reaches all of them.

`PodStore::attach_odrl_policy_graph(&Graph)` takes the policy *document*, since the asset
definitions live in it and `Rule::target` stays a bare IRI. The evaluator is untouched: it
is asked about the asset's IRI as it is about a graph's, so assignees, constraints, party
and asset collections mean the same for both.

### 5.2 What a rule on part of a graph does

* **Queries** (`query_as`, `query_json_as`, `ask_as`, `query_as_rewrite`, in every mode) run
  over the masked dataset of §1-D. `scoped_dataset(session, mode, {})` returns that
  dataset for any other engine entry point.
* **Whole-graph decisions say no.** `decide`, `accessible`, `view_for`, `WAC-Allow` and the
  update gate answer for a graph as a unit, and a caller told yes may serve all of it or
  replace it. So an applicable pattern prohibition of a read action removes `Read`,
  `Write` and `Append` from the graph, one of a change action removes `Write` and
  `Append`, and a pattern permission grants no mode. `Control`, which is over the
  access-control document, stays. Updates are the exception: they are authorized by the
  triple (§8).
* A pattern permission applies only where a whole-graph permission could: a stored graph,
  covered by an access-control document, with no static deny. An IRI that names a pattern
  asset is never granted as a graph.
* Whether a session is treated as seeing part of a graph follows from the policies alone.
  A mask that happens to hide nothing is still a mask, so its presence reveals nothing.

### 5.3 Fail-closed parsing

A malformed asset refuses the whole document and nothing is attached. (The first version
had the *rule* yield nothing. That is safe for a permission and fails open for a
prohibition.) Malformed is: no parseable pattern, not exactly one source graph, a
component that is not a concrete term or is given twice, an unknown property on a pattern
(a misspelt component would widen it), a pattern with no component, an asset that is a
blank node or not typed, a source graph that is an access-control document, a reserved
graph or another asset. Also refused: a rule with several targets, actions or assignees;
an asset named by an ODRL property other than a rule's `odrl:target` and `odrl:partOf`;
one asset IRI defined two ways across attached documents; and `odrl:conflict
odrl:invalid` with rules of both kinds, because a conflict between a rule on a graph and
one on part of it is not detected.

## 6. The replica cache

Two caches of one shape in `crates/sparq-solid/src/scope_cache.rs`: replicas keyed by
(graph, scope), and assembled datasets keyed by their members. Sessions with the same
access share both.

* **Keys are the values, not fingerprints.** The plan was to key on a hash of the
  normalized scope. Two scopes that collide would then share a replica, one session's
  mask serving another, so the key is the normalized scope itself, compared by equality.
* **Staleness.** The store's dataset is held in a wrapper whose every mutable borrow
  advances the write generation of every graph; a commit that knows the graphs its
  effects name advances only those. An entry is served only at the generation it was
  built at. A new write path therefore invalidates without having to know the cache
  exists, and over-invalidates at worst.
* **Bound.** Sixteen shards, each holding entries up to a fixed number of triples and
  evicting the least recently used. An entry above the bound is kept alone in its shard,
  since refusing to cache the largest graphs would rebuild exactly those on every query.
* **One build per miss.** Threads that miss the same entry wait for one build, which runs
  outside the shard lock.
* **v2 escape hatch** (only if measurement ever demands it): the in-line scan filter
  (§1-A) as an engine opt-in feature with a fuzzed differential oracle harness across
  every scan entry point. The bar it must clear is documented there.

A `ScopedDataset` is a snapshot. It is cheap to ask for again, so a caller that writes asks
for a new one.

## 7. Tests

* `tests/pattern_scope.rs`, `tests/pattern_scope_fuzz.rs`: caller-supplied scopes against
  a store with the hidden triples deleted.
* `tests/pattern_assets.rs`: random policies (graphs, assets and collections as targets,
  assignees, time bounds) over random WAC and ACP pods, every query form through every
  entry point, against a store holding only what the test's own reading of the policy
  leaves visible; each whole-graph decision; random writes, policy changes and queries
  against a freshly loaded store, for staleness; and random updates against the commuting
  property of §8.2.

## 8. Updates over a partly visible graph (issue #3053)

### 8.1 The questions

A SPARQL update reads (its `WHERE`) and writes, and with part of a graph hidden each half
can defeat the mask or damage what it hides:

* **`WHERE` over a masked region.** A condition that matches a hidden triple reveals it
  through what the update then does.
* **Blind writes.** `INSERT DATA` and `DELETE DATA` name their triples. May a session name
  one it cannot see, and what does the answer tell it?
* **Delete visibility.** `DELETE WHERE { ?s ?p ?o }` "empties" a graph for a session that
  sees half of it. Are the hidden triples removed, kept, or a reason to refuse?
* **Overwrite.** `CLEAR`, `DROP`, `COPY` and `MOVE` act on a graph without naming triples.

### 8.2 The property

For an update `U` by a session, with `V` the triples it can see and `H` the rest:

> `U` either is refused, changing nothing, or leaves the store as `U` applied to `V` would
> leave it, together with `H` less the triples `U` deletes and plus those it inserts by
> naming them. A triple hidden by a **prohibition** is never among those. Whether `U` is
> refused depends on the policies, on `U` and on `V`, never on `H`.

So an update is as blind to a hidden triple as a query is, a triple hidden by a prohibition
cannot be added, removed or probed for, and the store without the hidden triples is an
oracle for the implementation, as in §0.

### 8.3 Options

* **A. Refuse every update that touches such a graph.** Sound and tiny. One hidden triple
  takes away the use of `Write` on everything else in the graph, and an ODRL permission to
  change part of a graph can mean nothing.
* **B. Authorize the effects, with the `WHERE` over the masked dataset. CHOSEN.** Evaluate
  the `WHERE` over the dataset the session's queries use (§1-D), instantiate the templates
  into the triples to delete and insert, check each against the session's scopes, and
  commit them to the store. The property holds by construction for the `WHERE`, since the
  hidden triples are not in what it runs on, and by one check per triple for the rest.
* **C. Rewrite the update** with guards on its patterns and templates. Fails as §1-B does:
  every construct needs its own guard, and a missed one leaks silently.
* **D. Apply to the replica and merge back.** Same result as B. It writes the visible part
  twice and has to work out the difference that B has in hand.
* **E. Drop the effects the session may not have and apply the others.** Refused writes
  would look like successes, and a caller could tell which of its triples were dropped by
  reading back. B refuses the whole request, as an update that touches one unwritable
  graph is refused today.

### 8.4 The rules

For a graph a pattern rule applies to, a triple may be

| | when some grant covers it | and |
|---|---|---|
| inserted | `Write` or `Append` on the graph; or a pattern permission of `odrl:append`, or of `odrl:modify` and `odrl:delete` in one policy, matching it | no applicable prohibition of a read or change action on a pattern matching it |
| deleted | `Write` on the graph; or a pattern permission of `odrl:modify` and `odrl:delete` in one policy, matching it | the same |

* **A prohibition of reading also ends changing.** Otherwise a session could overwrite a
  value it may not know exists, or delete and re-add a guess. The refusal is decided by the
  triple's terms, so it is the same whether or not the store holds the triple.
* **A triple merely not granted for reading follows its write grant**, as in WAC, where
  `Append` without `Read` is the inbox case. Such a write is blind, and the answer to it
  says nothing: inserting a present triple and deleting an absent one succeed.
* **A `WHERE` needs read access to each graph it names**, as before; a graph the session
  sees part of counts as readable, also when the mask leaves nothing of it, which must
  not differ from a mask that leaves something.
* **`DELETE WHERE { ?s ?p ?o }` deletes what the session sees and keeps the rest.** A caller
  that takes the graph for empty afterwards is told no more than its queries tell it.
* **A pattern permission of a change action** is granted by the rules for whole graphs: the
  rule names the action itself (`odrl:use` is not enough), the graph is covered, not
  statically denied, and not a container, an access-control document or a group document.

Refused, by the graph-level path, because it asks for the whole graph and the session does
not have it:

* `CLEAR`, `DROP`, `CREATE`, `LOAD`, `COPY` and `MOVE` on such a graph (`ADD` is an
  `INSERT … WHERE` and follows the rules above);
* a request of several operations with a `WHERE` among them that involves such a graph. Later
  operations see earlier ones' writes, so it needs the masked dataset maintained along with
  the store as the request runs. A caller can send them one by one;
* an update that changes an access-control or group document as well as such a graph, since
  rules are always tried out on a fork first.

### 8.5 Implementation

`PodStore::pattern_update` in `crates/sparq-solid/src/pattern_scope.rs`, reached by every
update entry point before the graph-level path, which takes whatever it leaves. The engine
gains `where_update_effects_over(active, store, …)`: the `WHERE` runs on `active`, the masked
dataset, while `BNODE()` stays fresh against `store`, where the effects are committed, so a
new node can never merge with a hidden one. The commit is the one every update uses.
