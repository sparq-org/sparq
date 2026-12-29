// [GPT-5.6] sq-tag1q.4 — SPARQL-CRDT: Conflict-Free Replicated RDF Datasets under
// SPARQL Update, an Unofficial Proposal Draft.
//
// PROPOSAL STATUS. The opt-in crate sparq-crdt implements the replicated state, the join, the
// envelope codec, the durable journal and snapshots, and, behind a feature, SPARQL Update at the
// origin. No conformance class is claimed at this revision, so every normative statement is
// rendered inside an explicitly labelled Proposal block. The proposal identifiers are stable,
// testable requirements for that implementation.
//
// CLAIM BOUNDARY. The design establishes strong eventual consistency of the materialised
// RDF quad set under the assumptions in the convergence section. It does not claim serialisability,
// equivalence of distributed SPARQL Update intentions, constraint preservation, Byzantine
// tolerance, or any stronger consistency property.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite

#set document(title: "SPARQL-CRDT: Conflict-Free Replicated RDF Datasets under SPARQL Update")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")

// All requirements are proposals until an implementation claims conformance. Keeping the
// label at each assertion site makes that status visible in both HTML and PDF.
#let proposal(id, body) = context {
  let label = "Proposal [" + id + "]"
  if target() == "html" {
    html.elem("aside", attrs: (class: "note proposal", id: "req-" + lower(id)))[
      #html.elem("span", attrs: (class: "note-title"))[#label]
      #body
    ]
  } else {
    block(
      width: 100%,
      inset: 8pt,
      radius: 3pt,
      stroke: (left: 3pt + rgb("#c80")),
      fill: rgb("#fdf8ee"),
    )[
      #strong[#label] — #body
    ]
  }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  This document proposes a replicated RDF #emph[dataset] data type and a mapping from a
  deliberately scoped SPARQL 1.1 Update profile to joinable CRDT deltas. Each concrete quad
  addition receives a globally unique #emph[dot]; removals carry the dots observed at the
  update's origin; and replicas merge a per-quad dot store plus causal context using an
  associative, commutative, and idempotent join. Concurrent addition therefore wins over a
  removal that did not observe it. Named graphs are part of each quad key.

  `INSERT DATA` and `DELETE DATA` compile directly to add and observed-remove deltas.
  `DELETE/INSERT ... WHERE` is evaluated once against one origin snapshot and compiled to
  concrete quad-and-dot effects; receivers never re-evaluate its graph pattern. This gives
  strong eventual consistency of the materialised quad set when valid deltas are eventually
  delivered. It does #strong[not] make concurrently evaluated update intentions equivalent,
  serialisable, or constraint-preserving.

  Blank-node labels cannot identify the same node across replicas. This proposal therefore
  skolemises blank nodes at the origin boundary into globally unique, stable IRIs and never
  transports blank-node labels. Deltas and causal metadata live in a canonical out-of-band
  JSON journal/sidecar rather than in application RDF. Three independent conformance classes
  are defined: replica, delta-relay, and origin-evaluator. The entire normative surface is
  labelled #emph[Proposal] because no implementation claims conformance at this revision.
]

#sotd()

#intro-section("implementation-standing", "Implementation standing")[
  #strong[Proposal, partly implemented.] The opt-in crate `sparq-crdt` implements the replicated
  dataset state and join, the envelope codec, and the durable journal, snapshots and epoch changes
  described here. Its optional feature `origin-update` adds the origin-evaluator of @sec-update. The
  crate is tested against an executable model of the join and mutators, against the update
  evaluation of its query engine, and with the fixtures named in @sec-tests; that is evidence, not a
  proof. No current sparq crate claims any conformance class in this
  document. Every requirement appears in an amber #emph[Proposal] block and remains a proposal
  until an implementation claims it. Informative explanations,
  examples, prior art, and proof sketches outside those blocks are not requirements.
]

= Introduction <sec-introduction>

RDF graphs are mathematical sets, but deployed SPARQL services expose mutable graph stores:
the same triple may be inserted, removed, and reinserted, and an RDF dataset distinguishes the
default graph from named graphs. Offline-first and multi-writer deployments need those edits
to merge without electing one writer or imposing a total order on every operation.

The replicated value in this proposal is the #emph[visible set of quads], not a register
holding a serialised graph and not a replicated SPARQL program. The distinction matters.
Set membership can be made conflict-free with observed-remove semantics. A pattern update,
by contrast, first asks a query whose answer depends on the local snapshot. Running the same
source text at different replicas can select different quads, so the source operation itself
is not a commutative CRDT operation. @sec-update fixes the replication boundary at the concrete
quad effects computed at one origin.

== Goals and non-goals

The design has four goals:

- model the default graph and every named graph in one replicated RDF dataset;
- preserve causality for exact-quad additions and removals without wall-clock arbitration;
- accept duplicate, reordered delta delivery and permit state/snapshot merge; and
- give implementers concrete state, join, update-compilation, wire, journal, and conformance
  rules.

The following are outside this revision: graph-slot existence independent of graph contents;
SPARQL graph-management operations; inference closure replication; SHACL or ontology
constraint repair; access-control policy; Byzantine or malicious-replica tolerance; and a
total order or serial transaction history. Excluding them narrows the claim, not the ability
of an application to layer such mechanisms around this data type.

= Terminology, scope, and proposal status <sec-conformance>

== Requirement keywords

#proposal("CRDT-STATUS-1")[
  The key words #strong[MUST], #strong[MUST NOT], #strong[REQUIRED], #strong[SHALL],
  #strong[SHALL NOT], #strong[SHOULD], #strong[SHOULD NOT], #strong[RECOMMENDED],
  #strong[MAY], and #strong[OPTIONAL] in Proposal blocks are to be interpreted as described
  in #cite("RFC2119") and #cite("RFC8174") when, and only when, they appear in all capitals.
  An uppercase requirement outside a Proposal block has no normative force in this revision;
  this source intentionally contains none.
]

== Terms

- A #dfn[dataset identifier] is an absolute IRI naming one independently replicated dataset.
- A #dfn[replica identifier] is an opaque, globally unique byte string allocated to one
  durable counter lineage.
- A #dfn[quad] is `(subject, predicate, object, graph)`, where `graph = default` identifies
  the default graph and an IRI identifies a named graph.
- A #dfn[dot] is `(replica identifier, counter)`. It names one quad-addition event.
- A #dfn[causal context] is a compact set of dots that a replica has observed, including
  additions that are no longer visible.
- A #dfn[dot store] maps each quad to the non-empty set of live dots currently asserting it.
- A #dfn[data delta] is a fragment of the same dot-store/causal-context semilattice as full
  replica state. Joining it has the same visible effect as the origin mutation.
- An #dfn[origin snapshot] is the immutable visible dataset and causal context against which
  one SPARQL Update operation is evaluated.
- An #dfn[envelope] is the canonical out-of-band representation of one atomic origin delta.
- #dfn[Concurrent] means neither event is in the causal past of the other. It does not mean
  merely that wall-clock intervals overlap.
- #dfn[Strong eventual consistency] (SEC) means that replicas which have incorporated the
  same valid deltas have equivalent states and therefore the same visible quad set, and that
  quiescent replicas converge when every valid delta is eventually incorporated.

== RDF and SPARQL profile

#proposal("CRDT-SCOPE-1")[
  Version 1 of this proposal #strong[MUST] use RDF 1.1 term equality and the RDF dataset model
  #cite("RDF11-CONCEPTS"). Its SPARQL surface #strong[MUST] comprise `INSERT DATA`,
  `DELETE DATA`, and the `DELETE/INSERT ... WHERE` family, including its `INSERT ... WHERE`,
  `DELETE ... WHERE`, and `DELETE WHERE` abbreviations, as defined by
  #cite("SPARQL11-UPDATE"). A conforming origin-evaluator #strong[MUST NOT] silently accept an
  update form whose CRDT mapping is not defined in @sec-update. It #strong[MUST] reject a request
  that contains, or would insert, a triple term or a directional language-tagged string: RDF 1.1 has
  neither.
]

#proposal("CRDT-SCOPE-2")[
  The replicated value #strong[MUST] be a set of quads. It #strong[MUST NOT] represent the
  existence of an empty named-graph slot. Consequently, `CREATE`, `DROP`, `CLEAR`, `LOAD`,
  `COPY`, `MOVE`, and `ADD` are outside this profile and #strong[MUST] be rejected at this
  interface, also with `SILENT` and where they would change nothing. A named graph is present in
  the dataset that a `WHERE` pattern sees exactly while it contains a quad. A later profile may
  compile some of these operations to concrete quad deltas, but it cannot change the meaning of a version-1 envelope.
]

= Prior art and design rationale <sec-prior-art>

#emph[This section is informative.]

== SU-Set and Live Linked Data

Ibáñez, Skaf-Molli, Molli, and Corby introduced SU-Set, an operation-based observed-remove
set for RDF graphs updated with SPARQL Update #cite("SUSET"). It assigns unique identifiers to
inserted triples, evaluates pattern updates at the source, and sends the concrete deleted and
inserted triple sets downstream. That is the essential semantic boundary adopted here.

SU-Set relies on causal delivery and scopes itself to RDF graphs: its published treatment does
not solve blank nodes or named graphs. This proposal retains its evaluate-at-origin insight,
extends the set element from triple to quad, takes an explicit skolemisation position, and
uses delta-state join plus causal dot contexts so duplicate and reordered delivery is safe.

== m-ld

m-ld implements an RDF graph as a shared data type based directly on SU-Set
#cite("MLD-PAPER"). Its clones use logical clocks for causal ordering and keep an operation
journal so a peer can catch up after missing messages. m-ld also separates graph convergence
from higher-level vocabulary constraints: a converged RDF graph is not automatically a
semantically valid application object.

The lesson carried forward here is the durable journal, but with a different algebraic role:
an envelope is a joinable delta, so its duplicate delivery is harmless and its order is not a
precondition for the visible dataset to converge. Constraints remain explicitly outside the
SEC claim.

== NextGraph

NextGraph documents a graph CRDT based on the SU-Set/OR-set model and transports CRDT
transactions in repository branches whose commits form a causal DAG #cite("NEXTGRAPH-CRDT")
#cite("NEXTGRAPH-PROTOCOL"). It demonstrates that RDF CRDT operations fit a local-first
repository and commit/journal architecture.

This proposal does not adopt NextGraph's repository, membership, encryption, or consensus
protocols. It borrows the clean separation between a dataset branch identity, an immutable
delta record, and a relay that moves records without re-running application operations.

== Delta-state CRDTs, causal contexts, and dot stores

Delta-state CRDTs make each mutator return a small state fragment from the same join
semilattice as full state. The fragment can be merged idempotently over an unreliable channel
while retaining state-based convergence #cite("DELTA-CRDT"). Dotted causal CRDTs separate a
payload's live dots from a causal context that remembers observed dots; version-vector
prefixes plus a small dot cloud compress that context.

This proposal instantiates that pattern per RDF quad. A remove delta contains no replacement
value: it advances the context over exactly the live dots observed for that quad. The join can
then distinguish an observed dot, which the remove suppresses, from a concurrent add dot,
which survives.

== Why a plain last-writer-wins value is insufficient

A last-writer-wins register for the whole dataset discards unrelated concurrent edits. A
last-writer-wins bit per quad can converge, but it requires a total timestamp/tie-break policy,
turns clock or identifier order into user-visible conflict resolution, and cannot distinguish
two independent concurrent assertions from a delete that observed only one of them. It also
retains delete timestamps indefinitely or risks resurrection after delayed delivery.

The required semantics is causal rather than chronological: a removal suppresses the add
events it actually observed, and a concurrent add survives. Dots express that relation
directly. They do not make pattern-update intentions commutative; they make the concrete quad
effects mergeable.

= Replicated RDF dataset model <sec-data-model>

== Quad identity and named graphs

#proposal("CRDT-DATA-1")[
  A replica #strong[MUST] key membership by the complete quad `(s, p, o, g)`. The graph
  component #strong[MUST] be either the distinguished `default` value or an absolute IRI.
  Equal triples in the default graph and in a named graph, or in two different named graphs,
  #strong[MUST] be distinct CRDT elements. RDF-term and graph-name comparison #strong[MUST]
  use term equality, not value equality or serialised-string equality.
]

The visible RDF dataset is obtained by dropping the dot sets: every dot-store key whose value
is non-empty contributes its quad. Thus concurrent duplicate assertions remain one RDF quad
while their causal identities remain independently removable.

== Blank-node identity: mandatory skolemisation

Blank-node labels are syntax-local and are neither persistent nor portable RDF identifiers
#cite("RDF12-CONCEPTS"). Reusing `_:` labels between replicas would sometimes merge unrelated
existential nodes; renaming every delivery would sometimes split one origin node used by
several quads. Both choices corrupt RDF identity.

#proposal("CRDT-BNODE-1")[
  Every blank node entering the replicated dataset #strong[MUST] be replaced at the origin
  boundary by one globally unique Skolem IRI before query evaluation, quad comparison, delta
  creation, or journal persistence. The origin #strong[MUST] preserve one-to-one identity
  within the blank-node scope: repeated use of one label in one input scope maps to one IRI;
  distinct blank nodes map to distinct IRIs. A version-1 dot store or envelope #strong[MUST
  NOT] contain a blank-node term in any quad position.
]

#proposal("CRDT-BNODE-2")[
  Each dataset #strong[MUST] configure a controlled absolute `skolemBase` whose namespace is
  reserved from client-supplied IRIs. A minted IRI #strong[MUST] append an encoding of the
  dataset identifier, origin replica identifier, origin journal sequence, and a request-local
  blank-node index to that base. A Web-visible deployment #strong[SHOULD] use the
  `/.well-known/genid/` convention recommended by RDF Concepts. Replicas #strong[MUST NOT]
  de-skolemise these IRIs while the dataset remains replicated, because doing so would discard
  the portable identity on which quad equality depends.
]

#proposal("CRDT-BNODE-3")[
  `INSERT DATA` blank nodes #strong[MUST] receive a fresh mapping for each origin operation, as
  required by SPARQL Update. Blank nodes instantiated by an `INSERT` template #strong[MUST]
  receive a fresh mapping per solution and template label. Variables in a delete template
  #strong[MAY] bind existing Skolem IRIs; this is ordinary IRI equality, not blank-node label
  matching. An origin-evaluator #strong[MUST] reject a client IRI under `skolemBase` unless it
  is already a known minted term, whether the request spells the IRI out or computes it in an
  expression whose result it would insert. A term is known if it occurs in the visible dataset or if
  the origin still holds the envelope that minted it.
]

Skolemisation changes an existential blank node into a named witness, as RDF Concepts notes.
That semantic trade-off is explicit and is preferred here to ambiguous cross-replica
identity. Applications that cannot accept it are outside this profile.

== Dots and causal contexts

#proposal("CRDT-DOT-1")[
  A dot #strong[MUST] be a pair `(replica, counter)` with a non-zero unsigned counter. A
  replica #strong[MUST] durably advance its local dot counter before publishing the associated
  addition and #strong[MUST NOT] reuse a dot. If durable replica state is lost or cloned, the
  process #strong[MUST] allocate a new replica identifier rather than resume an uncertain
  counter lineage.
]

A causal context `C` denotes a set of dots. Its required compact representation is:

- `clock[r] = n`: every dot `(r, 1)` through `(r, n)` is in `C`; and
- `cloud`: the finite set of dots above, or in gaps outside, those contiguous prefixes.

Normalisation repeatedly moves `(r, clock[r] + 1)` from the cloud into the clock. Context
union is set union followed by normalisation. `contains(C, d)` tests membership in the denoted
set, not merely in the cloud.

#proposal("CRDT-CTX-1")[
  Implementations #strong[MUST] preserve the exact denotation of a causal context across
  normalisation, serialisation, restart, snapshot, and merge. They #strong[MAY] use another
  lossless internal encoding, but the interchange encoding #strong[MUST] expose the
  `clock`-plus-`cloud` form in @sec-interchange. A context entry #strong[MUST NOT] be discarded merely
  because its associated quad is no longer visible.
]

== Replica state and invariants

A full state is `State = (store, context)`:

- `store[q]` is a finite, non-empty set of live dots for quad `q`; and
- `context` is the causal context of all add dots observed by the replica, whether live or
  removed.

#proposal("CRDT-STATE-1")[
  A well-formed state #strong[MUST] satisfy all of the following invariants: every dot in
  `store` is contained in `context`; one dot occurs under at most one quad; no store entry has
  an empty dot set; every quad is blank-node-free and valid under `CRDT-DATA-1`; and every
  locally minted dot obeys `CRDT-DOT-1`. A replica #strong[MUST] fail closed on a state or
  delta that violates an invariant.
]

#proposal("CRDT-STATE-2")[
  The materialised dataset view #strong[MUST] contain exactly the keys `q` for which
  `store[q]` is non-empty. Causal metadata and journal records #strong[MUST NOT] appear as
  application RDF quads or SPARQL query results.
]

== State and delta join

For input states `A = (SA, CA)` and `B = (SB, CB)`, compute each quad's retained dots and the
union context as follows. A missing store entry denotes the empty set.

```text
join(A, B):
  C = normalize(union(CA, CB))
  for q in union(keys(SA), keys(SB)):
    both       = intersection(SA[q], SB[q])
    only_a_new = {d in SA[q] where not contains(CB, d)}
    only_b_new = {d in SB[q] where not contains(CA, d)}
    live       = union(both, only_a_new, only_b_new)
    if live is not empty: S[q] = live
  return (S, C)
```

The first term preserves a dot present on both sides. The second and third preserve dots that
the other side has not observed. A dot absent from one store but present in that side's
context was observed and removed, so it is not retained.

#proposal("CRDT-JOIN-1")[
  Full states and data deltas #strong[MUST] use the join above. Equality of contexts
  #strong[MUST] compare their denoted dot sets after normalisation. Implementations
  #strong[MAY] optimise indexes or iteration but #strong[MUST] produce the same store and
  context denotation. Merge #strong[MUST] be atomic with respect to readers.
]

== Primitive delta mutators

`add(q)` reads `D = store[q]` from one origin snapshot, reserves a fresh dot `d`, and returns the
delta state `({q: {d}}, {d} ∪ D)`: the new assertion replaces the ones the origin observed. `D` is
empty when `q` is not visible.
`remove(q)` reads `D = store[q]` from one origin snapshot and returns `(empty, D)`, where `D`
is encoded as a causal context. Removing an absent quad therefore returns the bottom/empty
delta. Batch add/remove composes these fragments with `join`.

#proposal("CRDT-MUT-1")[
  One concrete insertion intent #strong[MUST] mint exactly one fresh dot for each distinct
  inserted quad, even if that quad is already visible at the origin. Multiple identical
  instantiations within one SPARQL operation #strong[MUST] be deduplicated before dot minting.
  The delta's removal context #strong[MUST] contain exactly the dots live under each inserted
  quad in the origin snapshot, so the fresh dot replaces them.
  This metadata-only assertion is what makes that insertion win over a concurrent remove;
  it does not create RDF multiplicity.
]

Replacement does not change what is visible: the fresh dot asserts the same quad, and a dot the
origin has not observed stays live. It has two effects. The live dots of a quad are bounded by the
number of concurrent additions instead of growing with every repeated insertion. And a removal
that observed only the fresh dot is not undone by the late arrival of an older dot the fresh one
replaced, because the insertion already placed that older dot in the context.

#proposal("CRDT-MUT-2")[
  One concrete removal #strong[MUST] place exactly the dots visible under its quad in the
  origin snapshot into the removal context. It #strong[MUST NOT] invent a wildcard, timestamp,
  or future-dot tombstone. Therefore, a causally later remove suppresses observed additions,
  while an unobserved concurrent addition survives.
]

#proposal("CRDT-MUT-3")[
  When one origin operation both deletes and inserts the same quad, its delta #strong[MUST]
  be that of the insertion alone: it removes the old observed dots and carries a fresh live
  addition dot. The new dot #strong[MUST
  NOT] appear in that operation's removal context. Joining the delta therefore leaves the
  quad visible with the new dot.
]

= SPARQL Update compilation at the origin <sec-update>

== Common evaluation transaction

#proposal("CRDT-UPD-1")[
  An origin-evaluator #strong[MUST] execute each accepted SPARQL Update request as one local
  transaction that commits one envelope: (1) acquire an immutable origin snapshot
  `(view, context)`; (2) perform all SPARQL dataset selection, `WHERE` evaluation, template
  substitution, validation, and skolemisation against that snapshot and, from the second operation
  on, the local result of those before it (`CRDT-UPD-BATCH-1`); (3) compile the result to concrete
  add/remove delta components; (4) reserve a durable origin journal sequence and any add-dot
  counters; and (5) atomically persist the envelope, join it into local replica state, and record the journal
  sequence before acknowledging success. A failure before commit #strong[MUST] leave all
  three durable records unchanged. If the delta has neither adds nor removes, the origin-evaluator
  #strong[MUST] acknowledge success without committing an envelope, unless the request carries an
  idempotency key. Then it #strong[MUST] commit the empty envelope, which is the result that a retry
  under that key returns (`CRDT-UPD-RETRY-1`).
]

The `basis` field in @sec-interchange records the data causal context of the immutable snapshot. It
is audit metadata and an evaluation provenance boundary. It is not joined as the delta's
removal context, because doing that would incorrectly remove every observed dot omitted from
the delta payload.

== INSERT DATA

#proposal("CRDT-UPD-INSERT-DATA-1")[
  For `INSERT DATA`, the origin-evaluator #strong[MUST] resolve the request's target graph for
  every triple, skolemise request blank nodes per `CRDT-BNODE-3`, deduplicate the resulting
  quads, and invoke `add(q)` once per distinct quad. Receivers #strong[MUST] apply only the
  concrete envelope; they #strong[MUST NOT] parse or re-execute the source request.
]

SPARQL permits an implementation to process an already-present triple with no visible action.
This profile chooses to mint a new invisible add dot that replaces the observed ones, as
`CRDT-MUT-1` requires, so an explicit concurrent insertion has add-wins meaning. The envelope of an
`INSERT DATA` therefore has a `removes` entry for each inserted quad that was already visible.

== DELETE DATA

#proposal("CRDT-UPD-DELETE-DATA-1")[
  For `DELETE DATA`, the origin-evaluator #strong[MUST] resolve every ground triple to a quad,
  deduplicate those quads, and invoke `remove(q)` against the single origin snapshot. It
  #strong[MUST] reject blank nodes or variables as SPARQL 1.1 requires. A requested quad absent
  from the snapshot #strong[MUST] contribute no removal dots.
]

== DELETE/INSERT ... WHERE

The query pattern in a SPARQL `DELETE/INSERT` is not a commutative replicated operation. Two
offline replicas can evaluate the same `WHERE` text over different datasets and obtain
different solution multisets. Broadcasting the source and re-evaluating it would therefore
make replicas diverge.

#proposal("CRDT-UPD-WHERE-1")[
  The `WHERE` group graph pattern #strong[MUST] be evaluated exactly once at the origin using
  SPARQL 1.1 query semantics, including `WITH`, `USING`, and `USING NAMED` dataset selection.
  All delete and insert templates #strong[MUST] be instantiated from that one solution
  multiset using SPARQL 1.1 Update semantics. The evaluator #strong[MUST] then reduce the
  instantiated results to two concrete sets of quads, `D` and `I`; no solution binding or
  uninstantiated pattern is a replication operation.
]

#proposal("CRDT-UPD-WHERE-2")[
  For each quad in `D` or `I`, the origin-evaluator #strong[MUST] collect the live dots present in
  the origin snapshot. For each distinct quad in `I`, it #strong[MUST] mint one fresh add dot after
  applying `CRDT-BNODE-3`. It #strong[MUST] form one atomic delta whose store contains the new
  add dots and whose removal context contains the collected old dots. If a quad is in both
  sets, `CRDT-MUT-3` applies.
]

#proposal("CRDT-UPD-WHERE-3")[
  A replica or delta-relay receiving the resulting envelope #strong[MUST NOT] evaluate the
  original `WHERE` clause, recover update text, substitute bindings, or broaden a removal to
  newly matching quads. The only replicated intent is the envelope's concrete add dots and
  observed remove dots.
]

For example, origin A may evaluate `DELETE WHERE { ?s :status "stale" }` and observe one
matching quad. A concurrent origin B may add a second matching quad. A's envelope removes the
dots for the first quad only; B's unobserved add survives. Every replica converges on that
same outcome after both deltas arrive, but the result is not equivalent to interpreting A's
English-language intention as “remove all stale things globally.”

== Requests containing multiple operations and retries

#proposal("CRDT-UPD-BATCH-1")[
  Operations in one SPARQL Update request #strong[MUST] be evaluated in source order against
  the local result of preceding operations, as SPARQL requires. The origin-evaluator
  #strong[MUST] join their data-delta fragments into one envelope, which commits the entire
  request atomically. The joined fragment #strong[MUST] yield the same live store as that ordered
  evaluation, up to which fresh dots are minted. An addition that a later operation of the same
  request removes is omitted altogether, and no dot is minted for it; a later addition uses a fresh
  surviving dot.
]

#proposal("CRDT-UPD-RETRY-1")[
  The pair `(origin, sequence)` #strong[MUST] identify one envelope. An origin #strong[MUST]
  return the previously committed result when retrying a request under an already committed
  application idempotency key, and #strong[MUST NOT] mint replacement dots. It #strong[MUST]
  reject a different request under that key. Two requests are the same iff their texts are the same
  sequence of bytes in UTF-8. The key is the origin's own durable record and not part of the
  envelope. An application that lets the origin forget a key gives up this protection for it.
  Receivers #strong[MUST] treat byte-identical duplicate envelope identities idempotently and
  #strong[MUST] reject the same identity with different canonical bytes.
]

= Delta interchange and durable sidecar <sec-interchange>

== Out-of-band metadata decision

RDF 1.2 reifiers can describe statements related to triple terms
#cite("RDF12-CONCEPTS"). They are not selected for CRDT metadata here. A dot identifies one
add event for one #emph[quad], including its graph position, rather than merely the proposition
denoted by an RDF triple. Encoding dots, removals, clocks, and journal identities as ordinary
RDF would make replication bookkeeping visible to application queries, require reserved
graphs and filtering rules, and make the metadata itself subject to recursive update and
replication semantics.

#proposal("CRDT-WIRE-1")[
  Version-1 CRDT metadata #strong[MUST] be stored and exchanged out of band from application
  RDF as an append-only envelope journal plus an atomically checkpointed state sidecar. It
  #strong[MUST NOT] be encoded as asserted RDF, RDF 1.2 triple annotations, or reifier quads in
  the replicated dataset. A storage engine #strong[MUST] commit application indexes, CRDT
  state, and the journal record in one crash-consistent transaction or reconstruct all three
  from the committed journal before serving reads.
]

This is a semantic separation, not a claim that RDF cannot represent provenance. An
application may publish an informative RDF projection of journal events elsewhere, but that
projection is not the merge input and cannot replace the sidecar.

== Version-1 JSON envelope

The media type proposed for a single envelope is
`application/vnd.sparq-crdt-delta+json;version=1`. Its abstract JSON shape is:

```json
{
  "format": "sparq-crdt-delta/1",
  "dataset": "https://example.test/datasets/team",
  "epoch": "3",
  "origin": "cGVlci1h",
  "sequence": "42",
  "basis": {
    "clock": { "cGVlci1h": "87", "cGVlci1i": "19" },
    "cloud": [["cGVlci1i", "21"]]
  },
  "adds": [
    {
      "quad": "<https://ex/s> <https://ex/p> \"new\" <https://ex/g> .",
      "dot": ["cGVlci1h", "88"]
    }
  ],
  "removes": [
    {
      "quad": "<https://ex/s> <https://ex/p> \"old\" <https://ex/g> .",
      "dots": [["cGVlci1i", "19"]]
    }
  ]
}
```

`epoch` is the membership epoch in which the origin committed the operation. `origin` and
replica components use unpadded base64url. Epochs are unsigned decimal integers; sequence and
dot counters are non-zero unsigned decimal integers. All are encoded as JSON strings, avoiding
host-language JSON number limits. `quad` is one blank-node-free canonical N-Quads line. `basis`
is the complete data causal context observed before evaluation. One quad may occur in both `adds` and
`removes`: its fresh dot then replaces the observed ones (`CRDT-MUT-1`). The data delta joined at a
receiver is derived only as follows:

```text
delta.store   = each adds[i].quad -> { adds[i].dot }
delta.context = union(all adds[i].dot, all removes[i].dots)
```

#proposal("CRDT-WIRE-2")[
  An envelope #strong[MUST] contain exactly the fields shown above; `adds` and `removes`
  #strong[MAY] be empty but not both empty unless the origin operation committed a semantic
  no-op under an idempotency key. Each `dots` array #strong[MUST] hold at least one dot. Replica
  bytes #strong[MUST] use unpadded base64url per #cite("RFC4648"); `epoch` #strong[MUST] use its
  shortest decimal string;
  `sequence` and dot counters #strong[MUST] use their shortest non-zero decimal string; each
  quad #strong[MUST] use canonical N-Quads form per #cite("NQUADS") and #cite("RDFC10"); and
  the complete document #strong[MUST] use the JSON Canonicalization Scheme #cite("RFC8785")
  for hashing, equality, and transport.
]

#proposal("CRDT-WIRE-3")[
  `adds` #strong[MUST] be sorted by the UTF-8 bytes of `quad`, then replica bytes, then numeric
  counter. `removes` #strong[MUST] be sorted by `quad`; each `dots` array and `basis.cloud`
  #strong[MUST] be sorted by replica bytes then numeric counter. Arrays #strong[MUST] contain
  no duplicates. `basis.clock` keys are canonicalised by JCS. A decoder #strong[MUST] reject
  non-canonical input rather than normalise and accept a second byte representation of one
  envelope identity.
]

#proposal("CRDT-WIRE-4")[
  Before journal commit, a receiver #strong[MUST] validate the format version, dataset
  identifier, membership epoch, origin/sequence identity, canonical encoding, quad grammar,
  blank-node absence, dot uniqueness, and all state invariants. An envelope whose `epoch` is
  not the receiver's current membership epoch #strong[MUST] be rejected. An add dot's replica
  component #strong[MUST] equal the envelope's `origin`: an origin mints dots only in its own
  counter lineage. Every removed dot #strong[MUST] be contained in the envelope's own `basis`,
  since the origin observed it there. An add dot #strong[MUST NOT] be contained in `basis`, since
  it is fresh; it therefore #strong[MUST NOT] occur in the envelope's remove set either. One dot
  #strong[MUST NOT] occur under two quads of the remove set. If a received add or
  remove dot is live in the receiver's dot store under another quad, the envelope #strong[MUST] be
  rejected. Authentication and replica authorisation are deployment responsibilities outside the
  CRDT algebra; unauthorised envelopes #strong[MUST] be rejected before this validation path.
]

The `basis` rules matter because a removal takes effect through its dots alone. They catch a faulty
origin that names dots it never observed, such as a peer's future ones, which the join would then
suppress on arrival. They do not stop a malicious origin, which can forge `basis` to match:
assumption (f) of `CRDT-SEC-1` stands. A relay or service that keeps a data causal context of its own
can demand more, that every removed dot is already in that context. Because honest envelopes may
arrive out of order, it has to defer an envelope that fails this test until the missing additions
arrive, not discard it.

A forged removal spreads. Once a replica accepts one that names a dot nobody has minted yet, the dot
is in its causal context, and so in every `basis` and snapshot it produces from then on. The replica
whose dot it is must then fail closed on data from that peer, honest though the peer is. So a replica
that is shown a dot of its own it has no record of cannot tell whether its own history was lost or
cloned, or whether some origin forged the removal. It has to continue under a new identifier in both
cases, because the group would suppress the dot when it is minted.

The check for another quad covers the live store only. Once a dot has been removed, the state
`(store, context)` no longer records which quad it asserted, and a receiver is not required to keep
that history. It does not need it for safety: the dot is in the context, so `CRDT-JOIN-1` suppresses
any later add that carries it, under whichever quad. That no dot is ever minted for two quads is the
origin's duty under `CRDT-DOT-1`, and an assumption of `CRDT-SEC-1`. If an origin breaks it, by
sending different peers one dot under two quads, the damage is lasting: peers with the dot live under
one quad must reject the additions that name the other and, just as firmly, every honest removal that
does. The two groups then stay apart until each has removed the quad it holds under that dot.

A receiver may bound the size of its state. Refusing an otherwise valid envelope or snapshot
because of such a bound is not a rejection under `CRDT-WIRE-4`: the receiver does not add the envelope
to its journal frontier, and can accept it later, for example once other envelopes have filled the gaps
in its causal context. Since each envelope carries the whole context as `basis`, a replica that bounds
the size of envelopes ought to bound its context below that, or it can be left unable to commit. The
bounds should not let one origin use up the room of the others. Two facts help: within one membership
epoch an honest origin's sequences have no gaps, and an envelope whose causes have all arrived adds no
gap to the context.

== Journal frontier, relay, and catch-up

Envelope identities have their own journal context, separate from the data-dot context:
`(origin replica, origin sequence)`. It uses the same `clock`-plus-`cloud` representation.
This separate namespace records delete-only and no-op envelopes, which mint no data dot.

#proposal("CRDT-JOURNAL-1")[
  Every replica and delta-relay #strong[MUST] durably record the canonical bytes associated
  with each accepted envelope identity and maintain an exact journal frontier. Peers
  #strong[MUST] exchange frontiers and transfer envelopes missing from the receiver. Delivery
  #strong[MAY] be duplicated or reordered; an implementation #strong[MUST NOT] require
  exactly-once transport or wall-clock order for convergence.
]

#proposal("CRDT-JOURNAL-2")[
  A full snapshot #strong[MUST] carry the dataset identifier, the membership epoch it was taken in,
  the complete dot store, the complete data causal context, and the journal frontier under one format
  version. Joining snapshot state #strong[MUST] use `CRDT-JOIN-1`. A journal envelope #strong[MAY] be pruned only after a
  durable snapshot incorporates it and the relay's retention policy guarantees that a peer
  missing it can obtain an equal-or-newer snapshot. Pruning #strong[MUST NOT] discard the
  causal context needed to suppress removed dots.
]

== Membership epochs

The envelope epoch is an admission discriminator; no protocol for agreeing on a membership epoch or
its members, or for causal stability, is standardised here. What a replica does when its deployment
moves it to a later epoch is.

#proposal("CRDT-EPOCH-1")[
  A replica #strong[MUST] move only to a strictly later epoch, durably and atomically: after a
  crash it is wholly in the old epoch or wholly in the new one. The change #strong[MUST NOT] alter
  the dot store, the causal context, or the journal frontier. A replica #strong[MUST NOT] serve
  envelopes of an earlier epoch, since `CRDT-WIRE-4` obliges its peers to reject them. A peer that
  missed one #strong[MUST] be able to catch up from a snapshot of the current epoch.
]

#proposal("CRDT-EPOCH-2")[
  An origin #strong[MAY] re-issue one of its own envelopes of an earlier epoch under a fresh
  sequence and the current epoch. The re-issued envelope #strong[MUST] carry the same `basis`,
  `adds` and `removes`, including the same dots. This is not dot reuse under `CRDT-DOT-1`: each dot
  still names the same quad-addition event, so joining both envelopes, in either order or after a
  removal of those dots, has the effect of joining one.
]

Re-issuing does not close the gap in the origin's sequences at a peer that never got the original,
because the original is no longer served. A peer that bounds such gaps can therefore refuse the later
envelopes of an origin that re-issued many, for lack of room. It then has to join a snapshot of the
origin, or of another replica that has the originals, as `CRDT-EPOCH-1` provides.

A deployment that cannot
prove a stronger safe-compaction condition retains the compressed context. Replica identifiers
are never recycled, so a retired replica cannot resurrect an old counter lineage.

= Convergence and intention-preservation boundary <sec-convergence>

== Assumptions

#proposal("CRDT-SEC-1")[
  The SEC claim in `CRDT-SEC-2` applies only when: (a) replicas operate on the same dataset
  identifier and format version; (b) replica identifiers and dots are globally unique and
  durably monotonic; (c) all accepted states and deltas satisfy the invariants; (d) every
  generated valid delta is eventually incorporated directly or through a state/snapshot join;
  (e) all replicas use the specified RDF term equality and skolemisation boundary; and
  (f) replicas are non-Byzantine with respect to dot minting and delta construction.
]

== Precise convergence claim

#proposal("CRDT-SEC-2")[
  Under `CRDT-SEC-1`, the replicated RDF dataset #strong[MUST] provide strong eventual
  consistency: any two replicas that have incorporated the same set of valid deltas have
  equivalent causal-context denotations, equivalent live dot stores, and exactly the same
  materialised quad set, independent of delivery order, grouping, or duplication. If updates
  cease and every valid delta is eventually incorporated, every replica's materialised quad
  set converges.
]

The argument is the standard one for dotted sets. Context union is associative,
commutative, and idempotent. For each `(quad, dot)`, the join's membership decision depends
only on whether each operand carries the live dot or has observed it in its context; that
decision is likewise associative, commutative, and idempotent. The product over all quads is a
join-semilattice. Delta mutators return elements of that same semilattice, so grouping and
reordering cannot alter the least upper bound.

A Lean 4 development contains a mechanised proof of this argument for a hand-written model of
@sec-data-model #cite("CRDT-LEAN"). It covers the join of `CRDT-JOIN-1`, the delta mutators,
the clock-plus-cloud context, and replicas that mint dots as `CRDT-DOT-1` requires. Independent
human review of the model and its correspondence to this document is pending. The proof does not
cover RDF processing, the wire format, delivery protocols, or any implementation.

The join alone gives equal states even if two deltas use one dot for different quads: it drops
that dot from both. A conforming receiver instead rejects an envelope with a dot that is live in
its store under another quad (`CRDT-WIRE-4`), so its state could depend on which delta arrived
first. `CRDT-SEC-2` therefore needs the dot uniqueness that `CRDT-SEC-1` assumes. The proof derives
from `CRDT-DOT-1` that replicas never disagree about the quad of a live dot, and that the dot checks
of `CRDT-WIRE-4` accept every envelope of an origin that follows this document.

== Add-wins scope

#proposal("CRDT-INTENT-1")[
  For one exact quad, an addition whose dot is live in the origin snapshot of a later removal
  #strong[MUST] be absent after both effects merge. An addition concurrent with a removal
  #strong[MUST] remain live after both effects merge. Concurrent removals are idempotent. These
  are the complete intention-preservation claims of this proposal.
]

An origin may have observed an addition that an earlier removal or insertion had already
suppressed there. By `CRDT-MUT-2`, its next removal of the quad carries no dot for that addition.
The addition is absent wherever the earlier operation has been merged too. A replica that has the
addition and only the next removal can show the quad until the earlier operation arrives.

#proposal("CRDT-INTENT-2")[
  An implementation #strong[MUST NOT] describe dataset SEC as preservation of the source
  intention of a pattern-based update. It #strong[MUST NOT] claim linearizability,
  serialisability, global snapshot isolation, equivalence to evaluating every source update
  against one shared graph store, preservation of SHACL/OWL/application invariants, or
  convergence of instantaneous query answers before all deltas arrive. Such properties
  require coordination or a separately specified higher-level CRDT.
]

In particular, the system converges on the union/join of #emph[concrete effects]. Two origins
may validly compile identical update text into different effects. The effects converge; the
intents are not retroactively reconciled.

= Conformance classes <sec-classes>

Conformance is claimed independently for the following three roles. One product may implement
more than one role, but a claim for one does not imply another.

== Replica

#proposal("CRDT-CLASS-REPLICA-1")[
  A conforming #dfn[replica] #strong[MUST] implement the quad/skolem boundary for all imported
  state, the state invariants, dot/context representation, state and delta join, atomic local
  apply, canonical envelope validation, durable journal identity, snapshot import/export, and
  the visible-dataset projection. It #strong[MUST] pass the replica fixtures in @sec-tests.
  A replica need not parse or evaluate SPARQL Update.
]

== Delta-relay

#proposal("CRDT-CLASS-RELAY-1")[
  A conforming #dfn[delta-relay] #strong[MUST] validate envelope identity and canonical bytes,
  durably map each identity to exactly one byte string, exchange exact journal frontiers,
  deliver missing envelopes without rewriting them, and provide a snapshot recovery path when
  retention has pruned an envelope. It #strong[MUST] tolerate duplicate and reordered network
  delivery. A relay need not parse N-Quads beyond validation and need not materialise RDF.
]

== Origin-evaluator

#proposal("CRDT-CLASS-ORIGIN-1")[
  A conforming #dfn[origin-evaluator] #strong[MUST] implement the SPARQL profile and every
  origin transaction, blank-node, concrete-delta, batching, and retry rule in @sec-data-model,
  @sec-update, and @sec-interchange. It #strong[MUST] be connected to a conforming replica transaction so the snapshot,
  envelope, local join, and acknowledgement satisfy `CRDT-UPD-1`. It #strong[MUST NOT]
  delegate pattern evaluation to receiving replicas.
]

= Conformance fixtures and assertion index <sec-tests>

== Minimum fixture families

#proposal("CRDT-TEST-1")[
  A conformance suite #strong[MUST] test at least: add round-trip; observed removal; concurrent
  add versus remove in both delivery orders; duplicate delivery; all permutations of a small
  delta set; default-versus-named graph separation; two named graphs containing the same
  triple; state/snapshot join; context clock/cloud normalisation; dot reuse rejection;
  canonical-envelope rejection; and crash/retry idempotency. Every convergence fixture
  #strong[MUST] compare both the visible quad set and normalised causal metadata.
]

#proposal("CRDT-TEST-2")[
  Origin-evaluator fixtures #strong[MUST] include: `INSERT DATA` with repeated and fresh blank
  nodes; `DELETE DATA` of present and absent quads; `DELETE/INSERT ... WHERE` with overlap
  between delete and insert sets; `WITH` and `USING NAMED`; multiple operations in one request;
  and two divergent origin snapshots where the same `WHERE` source matches different quads.
  The last fixture #strong[MUST] demonstrate convergence after exchanging only the two
  concrete envelopes and #strong[MUST] reject receiver-side re-evaluation.
]

The fixtures are the JSON files in
#link("https://github.com/sparq-org/sparq/tree/main/crates/sparq-crdt/tests/fixtures")[`crates/sparq-crdt/tests/fixtures`]
of the sparq repository. `manifest.json` lists them by conformance class, `replica`, `relay` and
`origin-evaluator`, and the `README.md` there defines their format and how the expected values
follow from this document. They contain no output of an implementation, so that any implementation can
be tested with them. If a fixture and this document disagree, this document prevails. Passing them is
necessary for claiming a class, not sufficient.

== Assertion groups

#table(
  columns: 3,
  align: (left, left, left),
  table.header[Group][Sections][Subject],
  [`CRDT-STATUS`, `CRDT-SCOPE`], [@sec-conformance], [proposal status and supported profile],
  [`CRDT-DATA`, `CRDT-BNODE`, `CRDT-DOT`, `CRDT-CTX`, `CRDT-STATE`, `CRDT-JOIN`, `CRDT-MUT`],
    [@sec-data-model], [dataset state, identity, merge, and primitive deltas],
  [`CRDT-UPD`], [@sec-update], [SPARQL Update evaluate-at-origin compilation],
  [`CRDT-WIRE`, `CRDT-JOURNAL`, `CRDT-EPOCH`], [@sec-interchange], [canonical sidecar, relay, and recovery],
  [`CRDT-SEC`, `CRDT-INTENT`], [@sec-convergence], [precise guarantees and exclusions],
  [`CRDT-CLASS`], [@sec-classes], [replica, delta-relay, and origin-evaluator classes],
  [`CRDT-TEST`], [@sec-tests], [minimum conformance fixture families],
  [`CRDT-SVC`], [@sec-service], [optional replication feature of a SPARQL service],
)

= Replication as an optional feature of a SPARQL service <sec-service>

This section lets an existing SPARQL query or update service offer its dataset for replication.
It is also the text proposed as an amendment to #cite("SOLID-SPARQL-QUERY"); @sec-service-solid lists
what is specific to that document. No sparq server implements this feature yet. A replicating service
sees the dataset; if the server is not allowed to, replicas can use Profile BR of #cite("E2EE-SPARQL").

== The feature

#proposal("CRDT-SVC-1")[
  CRDT replication is #strong[OPTIONAL] for a SPARQL service. A service that does not offer it
  remains fully conformant to the SPARQL 1.1 Protocol #cite("SPARQL11-PROTOCOL") and to any SPARQL
  service specification that refers to this section. A #dfn[replicating service] is a SPARQL
  service that advertises the feature. It #strong[MUST] be a conforming replica and delta-relay, and
  #strong[MUST] satisfy the other requirements of this section.
]

#proposal("CRDT-SVC-2")[
  A replicating service #strong[MUST] advertise the feature in its SPARQL 1.1 Service Description
  #cite("SPARQL11-SERVICE-DESCRIPTION") with the four properties used below, and a service that does
  not implement it #strong[MUST NOT] use them. These properties #strong[MUST] be the same for every
  requester, whether or not that requester may use the endpoint. A client #strong[MUST] treat a
  description without `crdt:ReplicatedDataset` as meaning that replication is unavailable.
]

```turtle
@prefix sd:   <http://www.w3.org/ns/sparql-service-description#> .
@prefix crdt: <urn:jeswr:w3id:sparql-crdt:draft:2026-12#> .

<https://example.test/sparql> a sd:Service ;
  sd:endpoint <https://example.test/sparql> ;
  sd:feature crdt:ReplicatedDataset ;
  crdt:dataset <https://example.test/datasets/team> ;
  crdt:deltaFormat "sparq-crdt-delta/1" ;
  crdt:deltaExchange <https://example.test/sparql/deltas> .
```

The `crdt:` namespace is a placeholder. `crdt:dataset` is the dataset identifier of the envelopes and
`crdt:deltaExchange` is the endpoint of the next section.

== Delta exchange endpoint

A #dfn[hello] is the canonical JSON object with exactly the members
`dataset`, `epoch`, `format` with value `sparq-crdt-hello/1`, and `summary`, which holds a journal
frontier in `clock`-plus-`cloud` form.

#table(
  columns: 2,
  align: (left, left),
  table.header[Body][Media type],
  [hello], [`application/vnd.sparq-crdt-hello+json;version=1`],
  [one envelope], [`application/vnd.sparq-crdt-delta+json;version=1`],
  [several envelopes, as a JSON text sequence #cite("RFC7464")],
    [`application/vnd.sparq-crdt-delta+json-seq;version=1`],
  [snapshot], [`application/vnd.sparq-crdt-snapshot;version=1`],
)

#proposal("CRDT-SVC-3")[
  The delta exchange endpoint #strong[MUST] support these requests:

  - `GET` returns the hello of the service.
  - `POST` of a hello returns envelopes that the service holds and the frontier in the hello does not
    contain. The service #strong[MAY] return a part of them; the client repeats the request with its new
    frontier until the frontier contains that of the service. If an envelope needed for this has been
    pruned, the service #strong[MUST] answer 303 with the location of a snapshot that covers it.
  - `POST` of one envelope submits it. The service #strong[MUST] answer 204 after it has committed the
    envelope to its journal, and also when it already holds the same bytes. It #strong[MUST] answer 409
    when the epoch is not current, when it holds other bytes for the same envelope identity, or when
    `removes` names a dot that is not in its causal context yet, 403 when the client is not authorised
    (`CRDT-SVC-4`, `CRDT-SVC-5`), and 400 for any other validation failure. A 409 response
    #strong[MUST] have a problem details body #cite("RFC9457") whose `type` is, in the order of the three
    causes, `epoch-not-current`, `envelope-conflict` or `unknown-dot` in the `crdt:` namespace. The client
    changes its epoch, reports the conflict, or retries after the earlier envelope.

  Envelopes and snapshots #strong[MUST] be transferred as their exact canonical bytes.
]

#proposal("CRDT-SVC-4")[
  Envelopes, frontiers and snapshots describe the whole dataset, including graphs that a query by the
  same client would not show. A service with access control #strong[MUST] answer a request only if the
  client has a permission to replicate the dataset. That permission #strong[MUST] be granted explicitly
  and #strong[MUST NOT] be derived from the graphs the client can read when it makes the request. It
  lets its holder read every graph, including those that access control otherwise hides, and whoever
  grants it #strong[MUST] be told so. Any other client #strong[MUST] receive 403.
]

#proposal("CRDT-SVC-5")[
  A service #strong[MUST] accept an envelope only if all of these hold, and answer 403 otherwise:

  - the client is allowed to change every graph named in `adds` and `removes`;
  - the service has assigned the envelope's origin to that client;
  - the replica of every dot in `adds` is that origin; and
  - no dot in `removes` is live at the service under another quad.

  A dot in `removes` that is not in the service's causal context is a matter of order, not of permission.
  The service #strong[MUST NOT] accept the envelope either, but answers 409, so that the client can retry
  after the earlier envelope.
]

The effect of a removal comes from its dots, not from the graph it names. The last two rules therefore
stop a client from removing data in a graph it may not change, or data that does not exist yet.

Whoever holds the permission also sees quads that were removed, until the envelopes that contain them are
pruned. A client cannot submit another replica's envelope, so writes that a lost device had not submitted
stay lost.

#proposal("CRDT-SVC-6")[
  Queries #strong[MUST] be answered from the materialised dataset of the service's own replica. If the
  service accepts SPARQL Update for the dataset, it #strong[MUST] act as a conforming origin-evaluator and
  #strong[MUST] refuse with a 4xx status every update form outside `CRDT-SCOPE-1`. A successful response
  #strong[MUST NOT] state or imply that another replica has applied the change.
]

== Use with SPARQL query over Solid storage <sec-service-solid>

#cite("SOLID-SPARQL-QUERY") defines a read-only query service whose dataset has one named graph for each
RDF resource that the requester may read, and an empty default graph.

#proposal("CRDT-SVC-7")[
  When the feature is offered by such a service, the replicated dataset #strong[MUST] be the full set of
  these named graphs, and an envelope or snapshot with a quad in the default graph #strong[MUST] be
  rejected. Because that specification is read-only, its services #strong[MUST] refuse the submission of
  envelopes with 403 unless a separate specification for updates authorises it. The rules on disclosure
  in service descriptions of that specification apply to the properties of `CRDT-SVC-2`.
]

Blank nodes of the resources appear in query results as Skolem IRIs (`CRDT-BNODE-2`), which a service
without the feature would return as blank nodes. The IRIs contain the replica identifier of their origin.

= References

#references((
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("RFC4648", [Josefsson, S. #emph[The Base16, Base32, and Base64 Data Encodings]. RFC 4648,
    IETF, October 2006. https://www.rfc-editor.org/rfc/rfc4648.]),
  ("RFC8785", [Rundgren, A.; Jordan, B.; Erdtman, S. #emph[JSON Canonicalization Scheme
    (JCS)]. RFC 8785, IETF, June 2020. https://www.rfc-editor.org/rfc/rfc8785.]),
  ("RDF11-CONCEPTS", [Cyganiak, R.; Wood, D.; Lanthaler, M. (eds.) #emph[RDF 1.1 Concepts
    and Abstract Syntax]. W3C Recommendation, 25 February 2014.
    https://www.w3.org/TR/rdf11-concepts/.]),
  ("RDF12-CONCEPTS", [Kellogg, G.; Champin, P.-A.; Longley, D. (eds.) #emph[RDF 1.2 Concepts
    and Abstract Data Model]. W3C Recommendation, 2026.
    https://www.w3.org/TR/rdf12-concepts/.]),
  ("NQUADS", [Carothers, G. (ed.) #emph[RDF 1.1 N-Quads: A line-based syntax for RDF
    datasets]. W3C Recommendation, 25 February 2014. https://www.w3.org/TR/n-quads/.]),
  ("RDFC10", [Longley, D.; Kellogg, G. (eds.) #emph[RDF Dataset Canonicalization (RDFC-1.0)].
    W3C Recommendation. https://www.w3.org/TR/rdf-canon/.]),
  ("SPARQL11-UPDATE", [Gearon, P.; Passant, A.; Polleres, A. (eds.) #emph[SPARQL 1.1
    Update]. W3C Recommendation, 21 March 2013.
    https://www.w3.org/TR/sparql11-update/.]),
  ("SPARQL11-PROTOCOL", [Feigenbaum, L.; Williams, G. T.; Clark, K. G.; Torres, E. (eds.) #emph[SPARQL
    1.1 Protocol]. W3C Recommendation, 21 March 2013.
    https://www.w3.org/TR/2013/REC-sparql11-protocol-20130321/.]),
  ("SPARQL11-SERVICE-DESCRIPTION", [Williams, G. T. (ed.) #emph[SPARQL 1.1 Service Description]. W3C
    Recommendation, 21 March 2013.
    https://www.w3.org/TR/2013/REC-sparql11-service-description-20130321/.]),
  ("SOLID-SPARQL-QUERY", [Wright, J. (ed.) #emph[Access-Controlled SPARQL Query over a Solid Pod].
    Editor's Draft, consulted 24 December 2026. https://jeswr.github.io/solid-sparql-query/.]),
  ("E2EE-SPARQL", [Wright, J. #emph[E2EE-SPARQL: Querying End-to-End Encrypted RDF on the Client].
    Unofficial Proposal Draft, the sparq project. `site/specs/e2ee-sparql.typ`.]),
  ("RFC7464", [Williams, N. #emph[JavaScript Object Notation (JSON) Text Sequences]. RFC 7464, IETF,
    February 2015. https://www.rfc-editor.org/rfc/rfc7464.]),
  ("RFC9457", [Nottingham, M.; Wilde, E.; Dalal, S. #emph[Problem Details for HTTP APIs]. RFC 9457,
    IETF, July 2023. https://www.rfc-editor.org/rfc/rfc9457.]),
  ("SUSET", [Ibáñez, L. D.; Skaf-Molli, H.; Molli, P.; Corby, O. #emph[Live Linked Data:
    Synchronising Semantic Stores with Commutative Replicated Data Types]. International
    Journal of Metadata, Semantics and Ontologies 8(2), 119–133, 2013.
    https://doi.org/10.1504/IJMSO.2013.056605.]),
  ("MLD-PAPER", [Svarovsky, G. #emph[m-ld: Realtime Information Sharing with RDF].
    SEMANTiCS 2021, CEUR Workshop Proceedings 2941. https://ceur-ws.org/Vol-2941/paper1.pdf.]),
  ("NEXTGRAPH-CRDT", [NextGraph. #emph[Conflict-Free Replicated Data Types (CRDT)].
    https://docs.nextgraph.org/en/framework/crdts/.]),
  ("NEXTGRAPH-PROTOCOL", [NextGraph. #emph[Sync Protocol].
    https://docs.nextgraph.org/en/protocol/.]),
  ("DELTA-CRDT", [Almeida, P. S.; Shoker, A.; Baquero, C. #emph[Delta State Replicated Data
    Types]. Journal of Parallel and Distributed Computing 111, 162–173, 2018.
    https://doi.org/10.1016/j.jpdc.2017.08.003.]),
  ("CRDT-LEAN", [sparq project.
    #link("https://github.com/sparq-org/sparq/tree/main/formal/sparql-crdt-lean")[Lean 4 model
    of SPARQL-CRDT convergence]. `formal/sparql-crdt-lean`.]),
))
