<!-- sq-4lvq: README brought to template (deferred from sq-inzv). -->
# sparq-introspect

**Ontology / schema introspection** for the sparq RDF engine — an **opt-in** crate
(GenAI phase 2) that mines the *effective schema* a knowledge graph actually uses,
straight from the store's sorted permutation indexes. No models, no network, no extra
state, and **no GROUP BY**: every statistic is a sorted scan over indexes the store
already keeps. The output grounds NL→SPARQL prompts (budgeted text summaries; full JSON
for machines) and doubles as planner-grade statistics (the characteristic-set table is
a SOTA star-join cardinality estimator).

## 🚀 Quickstart

```rust,no_run
use sparq_introspect::{facets, FacetRequest, Introspection};

let graph = sparq_core::Graph::load_reader(std::fs::File::open("data/g.nt")?, "ntriples")?;
let ix = Introspection::build(&graph);

println!("{:?}", ix.classes);              // by instance count, with per-class usage
println!("{:?}", ix.predicates);           // global stats and observed/declared domain/range
println!("{:?}", ix.characteristic_sets);  // top sets and exact tail aggregates
println!("{:?}", ix.join_hints);           // cross-class (C, p, D) edges and triple counts
println!("{}", ix.entities);               // distinct typed subjects (void:entities)
println!("{:?}", ix.vocabularies);         // namespaces and well-known recognition

ix.save(sparq_introspect::sidecar_path_for("data/g.nt"))?;
let ix = Introspection::load("data/g.nt.introspect")?;
println!("{}", ix.to_json());                                // pretty JSON
println!("{}", ix.to_text_summary(2500));                    // at most 2500 characters
println!("{}", ix.to_void("http://ex.org/dataset"));         // VoID as N-Triples
println!("{}", ix.to_void_with_cs("http://ex.org/dataset")); // VoID plus characteristic sets
println!("{}", ix.to_shacl());                               // SHACL node shapes
println!("{}", ix.schema_summary_for(&["http://e/Person"], 2500)); // seed IRIs

let f = facets(&graph, &FacetRequest { class: Some("http://e/Person".into()),
    top_k: 10, ..Default::default() }); // grouped type/predicate/value distributions
println!("{}", f.to_json());
# Ok::<(), Box<dyn std::error::Error>>(())
```

## ✨ Features

- **Characteristic sets** (Neumann & Moerkotte, ICDE 2011) — one SPO scan groups
  subjects by their *exact* predicate set; each set carries its subject count,
  per-predicate triple counts (avg multiplicity), and the `rdf:type` histogram of its
  subjects. Top sets retained, exact tail aggregates.
- **Facet counts** (`facets`) — deterministic type/predicate/value distributions; default-off
  `numeric-facets` adds finite XSD numeric min/max/count plus ten equal-width buckets.
- **Schema summary** — classes with instance counts; per-class predicate usage with
  subject/triple counts, **coverage ratios**, and **per-class sample object labels**
  (`ClassPredicate::samples`, drawn only from *this* class's triples, so a minority class
  shows its OWN representative values rather than the predicate's global minimum); plus
  **observed domain/range** (most-common subject/object classes, inferred from usage)
  alongside any **declared** `rdfs:domain`/`rdfs:range` — real KGs are under-declared and
  mis-typed, so usage wins and both are reported.
- **Persisted `*.introspect` sidecar** (`save` / `load` / `from_json`,
  [`sidecar_path_for`]) — write the mined schema as JSON next to the dataset, then reload it
  without rescanning the graph. The format is exactly `to_json`'s, so a
  sidecar is also a plain JSON document. Every export runs off the loaded struct.
- **Cross-class join hints** — the `(subject_class) --predicate--> (object_class)` edge table
  with per-edge triple counts, mined in the *same* SPO scan as the characteristic sets.
- **Text summary** (`to_text_summary(budget_chars)`) — header totals → prefix glossary →
  classes with coverage + range hints + samples → characteristic-set patterns → predicate
  stats. A final `…` line marks elision if it fits.
- **VoID export** (`to_void`) — a [W3C VoID](https://www.w3.org/TR/void/) description as
  N-Triples (parses as Turtle too — no serializer dep), with exact `void:triples`,
  `void:entities`, `void:distinctSubjects`, `void:classes`, `void:properties`, and a
  `void:classPartition`/`void:propertyPartition` each. `void:distinctObjects` is **not**
  emitted — omitted rather than misleading (no global de-duplicated count kept).
- **VoID + characteristic-set source stats** (`to_void_with_cs`, federation A3/Z2) — a strict
  superset of `to_void` plus the mined sets under a documented sparq extension vocab `scs:`
  (`<http://sparq.dev/ns/cs#>`); the served federation-descriptor surface that primes a remote
  CostFed/Odyssey-class source-selector with star/multi-join cardinalities. In `sparq-server`,
  `GET /.well-known/void` needs both the `federation-descriptors` feature and the
  `--federation-descriptors` runtime flag (or `SPARQ_FEDERATION_DESCRIPTORS=1`).
- **SHACL node-shape export** (`to_shacl`) — each mined characteristic set as a W3C
  [SHACL](https://www.w3.org/TR/shacl/) `sh:NodeShape`. Each retained class shared by all
  subjects in the set becomes a `sh:targetClass`. Instances in other sets may lack the
  required predicates. Each non-type predicate gets a `sh:PropertyShape` with `sh:path`,
  `sh:minCount 1` and, when average multiplicity is one, `sh:maxCount 1`.
  Sets with no shared class in the histogram yield a target-less shape.
- **ABSTAT-style type minimalization** (`BuildOptions::minimalize_types`, off by default) — folds each subject's types to the most-specific set via the in-graph `rdfs:subClassOf` closure (no OWL/fetch; cycles tolerated); default full-type output unchanged. See the rustdoc.
- **Vocabulary detection** — namespaces in use (split at the last `#`/`/`) with distinct-term
  counts, recognised against a bundled offline table (rdf/rdfs/owl/xsd/foaf/skos/schema.org/
  dcterms/wd/dbo/…).
- **Retrieval-mode summary** (`schema_summary_for(seeds, budget)`) — a seed-scoped digest for
  KGs whose full schema overflows a prompt; filters the already-mined profiles by IRI (no
  re-scan).
- **Graph scoping** — `Introspection::build(&graph)` introspects the store of whatever
  `Graph` it is handed: the **default graph** for the top-level `&graph`, a **single named
  graph** for that graph's sub-`Graph` (fetch by name with
  [`Graph::named_graph(&name)`][named-graph], sq-quuu). There is **no cross-graph or
  union-of-all-graphs** build: a VoID / schema card is always scoped to exactly one graph, so
  on a multi-graph dataset run it per graph rather than expecting it to merge the quads.

  [named-graph]: https://docs.rs/sparq-core/latest/sparq_core/struct.Graph.html#method.named_graph
- **Cost** — the scans build a subject-to-types map and count each pair of subject and
  object classes per edge before trimming the output. This opt-in crate reads the public
  `sparq-core` scan surface.

The `olympics_introspect` example reports load / build / `to_json` / `to_text_summary` time
for the olympics and qlever-synthetic fixtures when present. Set `SPARQ_OLYMPICS_NT` and
`SPARQ_SYNTHETIC_NT` to override their paths. `tests/olympics.rs` checks that the summary
names the dataset's actual classes.

```sh
cargo run -p sparq-introspect --example olympics_introspect --release
# add `-- --json <path>` to also write the measurements as machine-readable JSON
# (STDOUT unchanged; timings are advisory/non-canonical, nothing committed)
```

## 📚 Learn more

- Design: [`research/genai-design.md`](../../research/genai-design.md)
- W3C VoID: <https://www.w3.org/TR/void/>

## License

MIT. sq-4lvq
