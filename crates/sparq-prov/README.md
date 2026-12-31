# sparq-prov

W3C **[PROV-O]** data-lineage records for data **derived** by a sparq operation —
a small, **opt-in** public API over sparq's term model.

When a sparq operation *derives* new triples from existing data, this crate
optionally records *who/what/when* produced them, as standard PROV-O RDF:
a `prov:Activity` (the operation, time-stamped), a `prov:Entity` (the result),
and the lineage edges `prov:wasGeneratedBy`, `prov:used`, `prov:wasDerivedFrom`.

The activity label records `CONSTRUCT`, `DESCRIBE` or the update kind. Follow
`prov:qualifiedAssociation/prov:hadPlan` to the `prov:Plan` whose `prov:value`
is the verbatim SPARQL. The association names the agent if supplied.

[PROV-O]: https://www.w3.org/TR/prov-o/

> Bead sq-ntcg · CDMC capability gap **CD-1** (first-class data lineage).

## 🚀 Quickstart

```rust
use sparq_core::Graph;
use sparq_prov::{derive_construct, ProvConfig};
use oxrdf::NamedNode;

let g = Graph::load_str(
    "@prefix ex: <http://ex/> . ex:alice ex:age 30 .", "turtle",
).unwrap();

// Run a CONSTRUCT and capture its PROV-O lineage, naming the input source.
let config = ProvConfig::with_inputs([NamedNode::new_unchecked("http://ex/src")]);
let d = derive_construct(
    &g,
    "PREFIX ex: <http://ex/> CONSTRUCT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
    config,
).unwrap();

let derived = d.triples();          // the data the operation produced
let lineage = d.prov_graph();       // its PROV-O record (Vec<Triple>)
let turtle  = d.prov_turtle();      // …serialised as prefix-compacted Turtle
let nt      = d.prov_ntriples();    // …or canonical N-Triples
```

## ✨ Features

- **CONSTRUCT/DESCRIBE lineage** — [`derive_construct`] wraps the engine's
  `CONSTRUCT`/`DESCRIBE` evaluation, times it, and returns a [`Derivation`]
  carrying both the derived triples and a PROV-O lineage graph.
- **SPARQL UPDATE lineage** — [`derive_update`] applies an `INSERT … WHERE` /
  `INSERT DATA` / `DELETE …` in place, captures the engine's *resolved* effect log,
  and returns an [`UpdateDerivation`]. The parsed operations determine the
  activity label. Comments and trailing declarations have no effect. Empty
  templates keep the `DELETE/INSERT WHERE` label. Graph management and multiple
  operations use `SPARQL UPDATE`. The **inserted**
  triples are *generated* (a `prov:Entity` `wasGeneratedBy` the update,
  `wasDerivedFrom` the matched inputs); the **deleted** triples are *invalidated*
  (`prov:wasInvalidatedBy`) — retraction is not derivation, so deletes are never
  claimed as generated/derived. A pure-delete update generates nothing (no result
  entity). Structural ops (`CLEAR`/`DROP`/`CREATE`) are recorded as an activity kind
  but carry no per-triple entity (a deliberate honesty boundary — see below).
- **Standard PROV-O shape** — for result entity `E`, activity `A`, inputs `Iᵢ`:
  `A a prov:Activity` · `E a prov:Entity` ·
  `A prov:startedAtTime/endedAtTime "…"^^xsd:dateTime` ·
  `E prov:wasGeneratedBy A` · `A prov:used Iᵢ` · `E prov:wasDerivedFrom Iᵢ` ·
  (optional) `A prov:wasAssociatedWith <agent>`. Every IRI is absolute, so the
  graph is valid PROV-O that round-trips through any RDF parser.
- **Opt-in** — pull in this crate explicitly or load the separate
  [`sparq-prov-wasm`](../sparq-prov-wasm/README.md) bundle used by the Lineage tool.
  The lean core and default wasm bundle stay independent of lineage.
- **Configurable identity** — IRIs default to stable, content-addressed
  `urn:sparq:prov:` nodes (same derivation ⇒ same IRIs); set `ProvConfig`
  `activity`/`entity`/`used`/`agent` to integrate with an external provenance
  store or named-graph scheme. The clock is injectable for deterministic tests.
- **Reasoner-materialization lineage** (`reason` feature) — `prov_from_proof`
  maps a `sparq-reason` `why()` proof tree to PROV-O: one `prov:Entity` per
  inferred fact, one `prov:Activity` per rule firing (labelled `cax-sco` /
  `rdfs9` / `prp-trp` / `n3-rule-i` / …), with `wasGeneratedBy` / `used` /
  `wasDerivedFrom` edges. Inference *is* derivation, and the proof tree is a
  *finer-grained* provenance than a single CONSTRUCT activity (it names the rule
  and exact premises for each fact). IRIs are content-addressed, and `prov_from_proofs`
  joins several proofs into one DAG with one derivation for each fact. Non-default
  feature: the `sparq-reason` dep is pulled only when you ask for `reason`.
- **Missing-answer explanation** (`why-not` feature) — `explain_missing` takes a whole
  SPARQL query and any part of an expected answer, and says why the query does not
  return it: the pattern without a match and the closest match, the `FILTER` that
  rejects it, each branch of a `UNION`, an `OPTIONAL`, `MINUS`, an aggregate with
  another value, `LIMIT` and more. `parse_answer` reads the expected values from text.
- **Missing triples as RDF** (`why-not` feature) — `why_not` takes one basic graph pattern
  (BGP) plus a fully-ground target binding and reports each absent triple.
  `why_not_report_ntriples` / `why_not_report_turtle` turn that into RDF 1.2: a `prov:Entity`
  per triple with `urn:sparq:prov:absent true`. Other algebra fails closed. <!-- sq-lsp7k -->
- **Dependency-light** — `xsd:dateTime` is formatted in-crate (no `chrono`/
  `time` dep); the formatter is the inverse of `sparq-core`'s dateTime parser,
  so a recorded timestamp parses back to the same instant (tested).

## Scope — covered vs deferred

| Derivation path | Status |
|---|---|
| `CONSTRUCT` / `DESCRIBE` (query → new graph) | ✅ covered here (`derive_construct`) |
| Reasoner materialization (RDFS / OWL-RL / N3) | ✅ covered (`reason` feature) — reuses `sparq-reason`'s per-fact `why()` proof trees: a *finer-grained* derivation provenance than PROV-O alone |
| SPARQL UPDATE data ops (`INSERT … WHERE`, `INSERT DATA`, `DELETE …`, `LOAD`) | ✅ covered here (`derive_update`) — inserts ⇒ generated/derived, deletes ⇒ `wasInvalidatedBy` |
| SPARQL UPDATE structural ops (`CLEAR` / `DROP` / `CREATE`) | ⛔ no per-triple entity (deliberate boundary — they change graph existence/emptiness, not triples-as-data; recorded only as the activity kind) |
| Missing answer of a query | ✅ covered under the non-default `why-not` feature (`explain_missing`); as RDF only for one BGP (`why_not`) |

The CONSTRUCT path is the cleanest, best-tested derivation in the engine and the
natural first PROV-O target; reasoner materialization reuses the existing proof
trees; UPDATE lineage reads the engine's resolved effect log so capture is exact
even for non-deterministic update text, and lists only what an operation really changed. sq-m3i0, sq-xwdd

## 📚 Learn more

- W3C PROV-O: <https://www.w3.org/TR/prov-o/>
- Skill: `skills/prov-lineage/SKILL.md`
- Hartig provenance research: `research/feature-research-hartig.md` (§6)
- CDMC CD-1 gap: `compliance/cdmc/gap-register.md`

## License

MIT — `publish = false` workspace member.
