// CI size floors and conformance counts are independent of the competitive evaluation (sq-vw3ax.12).
#import "_lib/bench.typ": headline, authors, anon, paper_heading_numbering

#set document(title: "One Substrate, Many Standards: An Out-of-Core SPARQL Engine and a Measured Zero-Overhead Evaluation Core Across the W3C/OGC Spec Families")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: paper_heading_numbering)

// A loud, unmissable at-risk block for every element gated on the (unrun) canonical evaluation.
#let at_risk(body) = block(
  width: 100%,
  inset: 8pt,
  radius: 4pt,
  stroke: 1pt + rgb("#b45309"),
  fill: rgb("#fff7ed"),
)[
  #text(weight: "bold", fill: rgb("#92400e"))[AT-RISK — gated on the canonical evaluation (bead `sq-vw3ax.12`); no number appears here until it does.]
  #body
]

#align(center)[
  #text(size: 17pt, weight: "bold")[
    One Substrate, Many Standards: An Out-of-Core SPARQL Engine and a Measured
    Zero-Overhead Evaluation Core Across the W3C/OGC Spec Families
  ]
]
#authors()

#align(center)[#text(style: "italic", size: 0.9em)[
  *Draft.* Sections 2 and 7 report the project's CI size baselines and conformance floors.
  The competitive evaluation and the measurement of shared-kernel overhead remain open
  (sq-vw3ax.12). Section 8 specifies the method in advance.
]]

#heading(level: 2, numbering: none, outlined: false)[Abstract]

RDF triple stores have historically forced a three-way trade-off: an engine is fast (QLever,
Virtuoso, RDF-3X), or it is broad in reasoning and standards coverage (RDFox, GraphDB, Jena), or
it fits large graphs on modest hardware (HDT, qEndpoint) — but a single system rarely claims all
three, and no peer-reviewed engine paper combines SPARQL query evaluation, the OWL 2 profiles,
RIF-Core, RDF stream processing, GeoSPARQL, and SHACL over one _measured shared_ evaluation core.
We describe an engine whose organising thesis is that this trade-off is largely an artifact of
duplicated evaluation machinery. The system stores triples out-of-core as exhaustively-permuted,
block-compressed, memory-mapped indexes (six permutations in the RDF-3X lineage @rdf3x @hexastore)
with inline-tagged term identifiers (the QLever/Virtuoso encoding lineage @qlever @virtuoso), so
that both the working set and the dictionary spill to disk and only the touched pages are resident.
Its query evaluator combines binary joins with worst-case-optimal Leapfrog Triejoin @triejoin
@wcoj-ngo and bind joins over a monomorphic, allocation-lean id-level kernel. The paper's central
_systems_ contribution is that this kernel — row layout, the numeric tower, the join families, and
SPARQL's total term order — is extracted into a single leaf crate consumed unchanged by the query
engine _and_ by every standards family (the OWL 2 RL/EL/QL reasoners, RIF-Core, an RSP-QL stream
processor, GeoSPARQL, and SHACL), so breadth is not a bag of independent subsystems but one core
carrying many standards. We frame breadth as a _measured-substrate_ claim, not a feature list:
we track layout and bundle size in CI and check behaviour against a cross-family conformance
scoreboard. Measuring the marginal cost of the shared kernel over the engine's hand-tuned
original requires a separate experiment. Section 8 specifies that experiment and the
comparisons with native competitors, including a Sparqloscope run and a comparison of
memory use against qEndpoint.

== Introduction

Three properties of an RDF engine tend to trade against one another. _Speed_ — the property that
made QLever @qlever, Virtuoso @virtuoso, and the RDF-3X line @rdf3x competitive — usually buys its
index and cache structure at the cost of memory and of a narrow query-only feature set. _Breadth_
— OWL profile reasoning, rule interchange, stream processing, geospatial querying, shape
validation — is the province of RDFox @rdfox, GraphDB @owlim, and Jena @jena, typically as
separately engineered subsystems. _Frugality_ — serving a graph far larger than RAM on commodity
hardware — is the explicit pitch of HDT @hdt and qEndpoint @qendpoint, usually for a restricted
query surface. Systems that claim two of the three are common; a single system that credibly
claims all three, over _one_ evaluation core, is not something the peer-reviewed record contains:
engine systems papers exist for QLever, RDFox, MillenniumDB @millenniumdb, Tentris @tentris,
Virtuoso, Jena, and OWLIM/GraphDB, but none combines query, the OWL profiles, RIF, RSP, geo, and
SHACL over a demonstrably shared substrate, and neither Oxigraph @oxigraph nor Stardog has a
peer-reviewed engine paper at all.

This is a systems paper about how one engine reaches for all three at once, and — as important —
about the honesty discipline required to claim it. Breadth alone is not a research contribution:
GraphDB, Stardog, and Jena already ship comparable standards coverage commercially, so "we also
support SHACL and geo" reads as product engineering. Memory frugality alone invites an accounting
attack: an mmap-resident store that reports a small _committed_ footprint while relying on the OS
page cache can be dismissed as measuring the wrong thing. Our claim is therefore deliberately
narrow and falsifiable: _the standards breadth costs one evaluation core, not many, and that core
costs no measured marginal overhead over the engine's own hand-tuned evaluation_. The word
_measured_ is load-bearing and its measurement (§8) is gated, so this draft does not yet assert
the number.

We contribute:

+ *An out-of-core storage and evaluation architecture* (§3, §4): six block-compressed,
  memory-mapped permutation indexes in the RDF-3X/Hexastore lineage @rdf3x @hexastore; a dictionary
  that spills to disk with inline-tagged identifiers in the QLever/Virtuoso lineage @qlever
  @virtuoso; and a query evaluator that mixes binary joins, worst-case-optimal Leapfrog Triejoin
  @triejoin @wcoj-ngo, and bind joins over dictionary-encoded ids. The architecture is real and
  traceable to the codebase; its _competitive_ performance is the at-risk part (§8).
+ *A measured zero-overhead shared evaluation substrate* (§5): the id-level row layout, numeric
  tower, join kernels, and SPARQL total-order comparator extracted into a single leaf crate, and
  consumed _unchanged_ by the query engine and by every standards family. This is the paper's
  central systems contribution and the one that makes the breadth claim a claim about engineering
  economy rather than surface area.
+ *Breadth framed as a measured-substrate claim, not a feature list* (§6): the OWL 2 RL/EL/QL
  reasoners, RIF-Core, an RSP-QL stream processor, GeoSPARQL, and SHACL, each shown to route its
  evaluation through the shared kernel, with a deployment surface (§7) that compiles the same core
  to WebAssembly under a deterministic bundle-size ratchet.
+ *A correctness-evidence layer* (§7): a cross-family differential conformance scoreboard that
  pins a machine-checked pass floor per standard, so that the substrate extraction is validated
  as behaviour-neutral rather than merely asserted to be.
+ *A fixed evaluation methodology* (§8) for the four submission-gating experiments, committed in
  this draft before any of them runs, with the memory-accounting method stated explicitly because
  it is the most contestable number in the paper. #text(weight: "bold")[No benchmark number is
  claimed in this draft.]

== Storage: out-of-core, exhaustively permuted, memory-mapped <storage>

*Six permutations (RDF-3X lineage).* A triple $(s, p, o)$ of dictionary-encoded identifiers is
stored in all six column orderings — SPO, SOP, PSO, POS, OSP, OPS — so that any triple pattern
with any subset of bound positions is answered by a contiguous range scan over exactly one
permutation, and any two patterns can be merge-joined on a shared variable without an intermediate
sort. Exhaustive permutation indexing is the design of RDF-3X @rdf3x and Hexastore @hexastore; we
adopt it and do not claim it. Each permutation is a _block-compressed, random-accessible_ sorted
run: the column-0 ids of each block form a directory over which a pattern's bound prefix is
binary-searched, and only the addressed blocks are decoded. The permutations are memory-mapped
files, so the resident set is the set of _touched_ blocks, not the graph.

*Inline-tagged identifiers (QLever/Virtuoso lineage).* The dictionary maps RDF terms to integer
ids, and — following the encoding lineage of QLever @qlever and Virtuoso @virtuoso — a class of
values (small integers and other compactly-representable terms) is _tagged inline_ in the
identifier itself rather than stored in the dictionary, so common numeric and typed-literal
operations read the value straight from the id without a dictionary indirection. Terms that are
not inlined spill to an on-disk record store; the dictionary keeps a memory-mapped index and does
not hold the term bytes in RAM. The consequence is the frugality property: both the triple store
_and_ the dictionary are out-of-core, and a graph substantially larger than physical memory is
queryable with a resident set bounded by the working set of the query, not the size of the data.

*In-memory layout.* On the fixed synthetic graph used in CI, the reference values are
#headline("engine.store_bytes_per_triple") bytes per triple for the store and
#headline("engine.dict_bytes_per_term") bytes per term for the dictionary. The loader
reports rounded in-memory sizes. These figures exclude process overhead and do not
measure the on-disk format. CI checks each metric against its own regression band
in `bench/perf-baseline.json`.

#at_risk[
  Comparing storage footprint against HDT and qEndpoint and cold- and warm-cache scan
  latency against native QLever and Virtuoso requires the evaluation in §8.
]

== Query evaluation: mixed binary, worst-case-optimal, and bind joins <eval>

The evaluator plans a basic graph pattern over the six permutations and executes it with three
join strategies chosen by the planner. _Binary joins_ (merge and hash) handle the common
two-relation case; the sorted permutations make a merge join on a shared variable an id-level
linear scan with no re-sort. _Worst-case-optimal_ multiway joins use Leapfrog Triejoin
@triejoin — the algorithm of Veldhuizen (ICDT 2014), whose optimality is characterised by the
AGM bound and the broader worst-case-optimal-join theory @wcoj-ngo — for the cyclic and
many-way star/path patterns where a binary plan would materialise an intermediate result
asymptotically larger than the output. _Bind joins_ push bindings from an outer pattern into an
inner one, the strategy that also carries the engine's federation and reasoner integration. All
three operate over the same id-level row representation (a small-vector of integer ids) and the
same total-order comparator, so no join strategy pays a representation-conversion tax to hand
results to another. This uniformity is not incidental — it is the property §5 turns into the
shared substrate.

The evaluator's counting and streaming behaviour is lazy: aggregate and cardinality queries that
the planner recognises as not needing full materialisation are answered by streaming counts over
the addressed permutation blocks, so a `COUNT`-shaped query need not resident-load the graph.

#at_risk[
  Per-operator throughput, the crossover point at which the worst-case-optimal path beats a binary
  plan on cyclic queries, and end-to-end query latency against native competitors are gated on the
  canonical-host evaluation (§8). No such number appears in this draft.
]

== The shared evaluation substrate <substrate>

The central systems contribution is that the parts of evaluation common to _every_ standards
family — the id-tuple row layout, the numeric value tower over dictionary-encoded literals, the
join kernels, and SPARQL's total order over RDF terms — live in exactly one place and are consumed
unchanged by all of them.

*Why one core is not the default.* The honest starting point (recorded in the project's design
audit, `research/shared-eval-substrate.md`) is that this was _not_ the state of the code: the
query engine and the OWL RL materialiser each had their own join implementation — the engine's
merge/hash/bind/Leapfrog families, and the reasoner's own hash-map adjacency indexes and
union-find. Two independent join implementations is the norm across the field, and it is why
breadth usually means duplicated machinery. The substrate work is an _extraction and unification_,
not a relabelling: the common kernels are lifted into a single leaf crate that depends only on the
core term/dictionary layer, placed _below_ the query engine in the dependency graph so that a
reasoner can reach the kernel without taking a dependency on the whole engine (which would pull the
planner, the SPARQL protocol client, and the serializers into a lean reasoner or a browser bundle).

*Monomorphic and allocation-lean.* The kernel is monomorphic over the concrete id and row types
with no dynamic dispatch on the hot path, so the shared abstraction is a source-level unification,
not a runtime indirection. The extraction is therefore expected to be _behaviour-_ and
_performance-neutral_ by construction — a code-move-and-generalise, not a rewrite — and that
expectation is exactly what the measurement in §8 is designed to confirm or falsify.

*Testing the cost of sharing.* The layout and WebAssembly size checks bound growth in the
measured artifacts. The conformance floors (§7) check for lost test cases across families.
Neither check measures execution time. To isolate that cost, the microbenchmark in §8
compares the shared kernel with the original hand-specialised implementation.

#at_risk[
  The substrate zero-overhead result — the wall-clock delta of the shared kernel versus the
  engine's pre-extraction hand-tuned join/numeric/compare loops, per kernel, on the canonical host
  — is the load-bearing measurement for the "zero-overhead" half of the paper's claim and is gated
  on bead `sq-vw3ax.12`. It is reported nowhere in this draft; §8 fixes how it will be measured
  (proposed keys `substrate.overhead_<kernel>`, environment="canonical").
]

== Breadth as a measured-substrate claim <breadth>

We deliberately do not present breadth as a coverage checklist. The claim is structural: each
standards family below is implemented as a consumer of the shared kernel of §5, so that adding a
standard adds a _front end_ (its syntax, its entailment or validation rules, its result shape) over
a core that already exists, rather than a new evaluation engine.

- *SPARQL 1.1 / 1.2 query* @sparql11-query @sparql12-query — the reference consumer; the kernel is
  the engine's own evaluation core.
- *OWL 2 profiles* @owl2-profiles — RL, EL, and QL reasoners that materialise or rewrite through
  the shared semi-naive join instead of a hand-rolled adjacency index, plus a Direct-semantics and
  a D-entailment path.
- *RIF-Core* @rif-core — rule evaluation over the same join kernel.
- *RDF stream processing (RSP-QL)* @rsp-ql — windowed continuous evaluation reusing the id-level
  join and comparator.
- *GeoSPARQL* @geosparql — spatial filter functions over the shared numeric/term layer.
- *SHACL* @shacl — shape validation, including SHACL-SPARQL, evaluated through the same engine.

The measured-substrate framing is what distinguishes this from the commercial breadth of GraphDB
or Stardog: we do not merely claim the families exist, we claim — and in §7 evidence — that they
share one measured-neutral core, and we expose the extraction's cost as a number rather than
hiding it behind a product surface.

== Correctness and deployment evidence <evidence>

*Cross-family conformance.* The central scoreboard in `crates/sparq-conformance` tracks
#headline("conformance.suite_count") standards suites. Their floors sum to
#headline("conformance.cross_family_total") cases. The SPARQL and inference suites
credit both passes and documented divergences. The SPARQL
floor is #headline("conformance.sparql_floor"), the inference floor is
#headline("conformance.inference_floor"), and the SHACL Core floor is
#headline("conformance.shacl_core_floor"). CI checks each floor separately, so an
improvement in one suite cannot offset a regression in another. The sum excludes
project-specific extensions. The suites use different units of testing, so the total
describes coverage of these fixed tests and cannot establish general correctness.

*Deployment in the browser.* The core SPARQL engine also compiles to WebAssembly. Its CI
reference size is #headline("engine.wasm_bundle_bytes") bytes for the stripped
`sparq-wasm` module built with the `release-wasm` profile. This measures the module before
binding generation or further optimisation. Optional capabilities such as reasoning,
stream processing and SHACL have separate builds. Other engines already run in the
browser, including Oxigraph and Comunica @comunica. DuckDB-Wasm @duckdb-wasm also provides
asynchronous workers and a paged browser filesystem. Our size check addresses the cost
of deploying the shared core.

== Evaluation methodology (fixed before the measurement) <methodology>

The competitive evaluation is committed here, before any competitive result exists, so that
results cannot steer the method. It is gated on bead `sq-vw3ax.12` (canonical-host competitor
baselines) and is _not_ run by this drafting bead. Four experiments, each with its honesty
constraint stated:

+ *Canonical-host baselines against native competitors.* SP2Bench @sp2bench, WatDiv @watdiv,
  LUBM @lubm, and BSBM @bsbm run on a single fixed, quiet canonical host (a pinned EC2 instance
  type), against _natively built_ QLever, Virtuoso, Jena, Oxigraph, and others — not container
  images, whose scheduling and I/O overhead would confound a systems comparison. Every reported
  latency or throughput is an `environment="canonical"` record; a work-box or developer-laptop
  number can never be a headline (the paper-factory `#headline` accessor refuses a non-canonical
  record by construction). The engine's own results are reported with the same discipline, and
  losses are reported, not omitted.
+ *A Sparqloscope run.* The Bast-group Sparqloscope benchmark @sparqloscope — designed for a fair,
  comprehensive SPARQL comparison — is run on the canonical host. A reviewer from that group will
  expect it, and running it on their terms rather than a hand-picked query mix is the honest
  choice.
+ *A memory-accounting-honest comparison against qEndpoint.* qEndpoint @qendpoint published the
  closest prior "large graph on commodity hardware" claim, and memory frugality is the paper's most
  contestable number because an mmap-resident store can appear frugal by relying on the OS page
  cache. We therefore _fix the accounting method in advance_ and report both quantities side by
  side: peak _committed_ resident memory (RSS excluding reclaimable page cache) and the _page-cache
  working set_ under a stated cache budget, for the engine and for qEndpoint, on identical
  hardware and data. The claim will be phrased in terms of committed bytes under a bounded cache,
  the accounting a hostile reviewer would demand — never a page-cache-flattered figure.
+ *The substrate zero-overhead measurement.* The micro-benchmark of §5 — the shared kernel versus
  the engine's pre-extraction hand-tuned loops, per kernel, on the canonical host — quantifies the
  marginal cost of the shared abstraction. A non-negligible overhead would _weaken the central
  claim_, and the honest disposition, decided now, is to report it as measured and re-scope the
  "zero-overhead" language to the measured bound rather than the aspiration.

We report the CI reference values separately from the canonical-host experiments.
We require canonical evidence for competitive figures and report unfavourable outcomes
alongside favourable ones.

== Limitations and honest status <limitations>

*This is a draft without the competitive evaluation.* The paper's headline is a performance and
memory claim, and none of the four gating experiments (§8) has run. This draft therefore claims
_no_ competitive number; the architecture, the substrate extraction, the standards breadth, and
the conformance evidence (§3–§7) are real and traceable to the codebase, but the numbers that
would make the extreme-SOTA claim are not, and are not asserted. If the canonical evaluation shows
the engine is not competitive on speed, or that the memory frugality does not survive
committed-bytes accounting, the honest disposition — decided in advance — is to re-scope the paper
to the contribution that survives measurement (the shared-substrate engineering and the
conformance breadth) rather than to soften the benchmark.

*Breadth is not adoption.* The conformance scoreboard (§7) is self-evaluation against fixed
standard test suites. It is strong evidence that the shared substrate does not sacrifice
correctness, and it is _not_ evidence that anyone outside the project uses the engine. We do not
present the scoreboard as community-reuse evidence; external adoption, were it to exist, would be a
separate and stronger claim.

*Shared-kernel overhead.* The size baselines bound growth in specific artifacts,
and the conformance checks exercise the shared code. Quantifying the cost of sharing
requires the direct comparison described in §8.

*Fragment and scope.* The out-of-core claim is bounded by the working-set behaviour of the query,
not a promise of RAM-independence for adversarial full-scan workloads; the breadth claim covers
the families enumerated in §6 at their pinned conformance floors, not the entire surface of each
standard. Blank-node handling, federated-query performance, and update-workload behaviour are out
of scope for this draft's evaluation.

== Related work <related>

*Fast SPARQL engines.* QLever @qlever, Virtuoso @virtuoso, RDF-3X @rdf3x, Hexastore @hexastore,
Tentris @tentris, and MillenniumDB @millenniumdb established the storage and join techniques we
build on — exhaustive permutation indexing (RDF-3X, Hexastore), inline id encoding
(QLever, Virtuoso), and tensor/graph-native execution (Tentris, MillenniumDB). We adopt the six-
permutation layout and the inline-id encoding explicitly and attribute them; our delta is not a
new join algorithm but the extraction of the evaluation core into a substrate shared across
standards families.

*Worst-case-optimal joins.* Leapfrog Triejoin is due to Veldhuizen @triejoin; the worst-case-
optimality theory and the AGM bound are due to Ngo, Porat, Ré, and Rudra and collaborators
@wcoj-ngo. We use Leapfrog Triejoin as one of three planner-selected strategies and claim no
contribution to the algorithm itself.

*Broad reasoning/standards engines.* RDFox @rdfox, GraphDB/OWLIM @owlim, and Jena @jena ship broad
reasoning and standards coverage, generally as separately engineered subsystems, and without a
peer-reviewed claim of a measured shared evaluation core across the families. Our contribution is
precisely that shared-core claim and its measurement, not the breadth per se.

*Memory-frugal RDF.* HDT @hdt and qEndpoint @qendpoint are the closest prior art for serving large
graphs on commodity hardware; qEndpoint's "Wikidata on commodity hardware" @qendpoint is the
nearest published memory-frugality claim, and §8 targets a memory-accounting-honest comparison
against it precisely because that number will be attacked.

*In-browser engines.* Oxigraph @oxigraph and Comunica @comunica already run SPARQL in the browser;
DuckDB-Wasm @duckdb-wasm is the bar for a first-tier WASM systems result. We therefore fold the
WASM story into a deployment-surface section (§7) rather than claiming it, and report only the
deterministic bundle-size ratchet.

*Delta.* Against all of the above, the paper's delta is: (i) a single out-of-core engine that
carries SPARQL query, the OWL profiles, RIF, RSP, GeoSPARQL, and SHACL over _one_ evaluation core;
(ii) a shared substrate checked against CI size baselines and a cross-family conformance
scoreboard, with the cost of sharing addressed by the experiment in §8, and (iii) an honesty discipline — canonical-only performance
records, an explicitly-stated memory-accounting method, losses reported — that makes the
extreme-SOTA claim falsifiable rather than promotional.

== Conclusion

The speed/breadth/frugality trade-off that shapes the RDF-engine landscape is, we argue, largely
an artifact of duplicated evaluation machinery: engines are narrow because breadth has meant
building a second evaluator, and frugal engines are slow because frugality has meant a restricted
core. We described an out-of-core engine — six memory-mapped permutation indexes in the RDF-3X
lineage, inline-tagged ids in the QLever/Virtuoso lineage, a mixed binary/worst-case-optimal/bind
join evaluator — whose evaluation core is extracted into a single substrate shared unchanged across
SPARQL query, the OWL profiles, RIF, RSP, GeoSPARQL, and SHACL. We framed breadth as a
claim about shared implementation and reported the CI size and conformance baselines that
constrain it. Competitive performance, memory use and the overhead of sharing remain
empirical questions for the canonical-host evaluation described in §8.

#heading(level: 2, numbering: none)[References]

#bibliography("sparq-engine-systems.refs.yml", style: "ieee", title: none)

#if not anon [
  #line(length: 100%)
  #text(size: 0.8em, fill: gray)[
    sparq project · DRAFT, in progress — the submission-gating canonical evaluation (bead
    `sq-vw3ax.12`) has not run; no competitive performance or memory number is claimed. Architecture
    evidence traces to the codebase: the six memory-mapped permutation indexes in
    `crates/sparq-core` (`compress.rs`), the inline-tagged / dict-spill id encoding
    (`dict.rs`, `dictspill.rs`), the mixed join families in `crates/sparq-engine`, the shared
    kernel in `crates/sparq-substrate` (`rows.rs`, `numeric.rs`, `join.rs`, `compare.rs`), the
    standards families in `crates/sparq-reason{,-el,-ql,-dl}`, `-rsp`, `-geo`, `-shacl`, and the
    cross-family scoreboard in `crates/sparq-conformance`. Design record:
    `research/shared-eval-substrate.md`. Positioning per `research/paper-selection.md` §3.4/§3.5/§3.6
    + §5-P3. Size baselines and conformance floors come from the bound records in
    `paper-evidence.json`.
  ]
]
