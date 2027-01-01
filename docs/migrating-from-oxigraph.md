<!-- [OPUS-4.8] sq-d1axm: migration guide (#1128); folds the oxrdf-version matrix (#1124) and links the result-shape diff (#1123). -->
# Migrating from Oxigraph to sparq

sparq and [Oxigraph](https://github.com/oxigraph/oxigraph) share the same RDF
term foundation — the **`oxrdf`** crate — so the *data model* (IRIs, blank nodes,
literals, named graphs) is byte-for-byte interoperable. What differs is the
**store API surface** and the **query-result shape**. This guide maps the common
Oxigraph operations to their sparq equivalents so a port is mechanical rather
than trial-and-error.

It targets the **Rust API** (`sparq-core` + `sparq-engine`). The JavaScript/WASM
surface is covered separately in [`js/README.md`](../js/README.md) and the
[`javascript-wasm`](../skills/javascript-wasm/SKILL.md) skill; the WASM-build
differences are in [§ WASM](#wasm-compilation).

> sparq uses **immutable indexes** in memory by default. The `mmap` feature
> supports on-disk stores. A delta overlay handles incremental changes.
> Oxigraph supports transactions over RocksDB or in memory. sparq does
> not expose Oxigraph's transaction API — see
> [§ What sparq does NOT replace](#what-sparq-does-not-replace).

## oxrdf version compatibility (#1124)

sparq's workspace pins `oxrdf = { version = "0.3", … }`, which **resolves to
`oxrdf 0.3.3`** — *exactly* the version Oxigraph 0.5 depends on. So `oxrdf::Term`
/ `NamedNode` / `Literal` / `Quad` values flow between an Oxigraph 0.5 store and
sparq without conversion: there is **no type-incompatibility gap to bridge**, and
no version bump is required on either side. When building both in this
workspace, enable Oxigraph's `rdf-12` feature so its evaluator handles the
same triple terms as the shared parser.

Verify the resolved version in any checkout with:

```sh
cargo tree -p sparq-core -i oxrdf
# oxrdf v0.3.3
```

| Crate            | oxrdf line | Resolves to | Notes |
| ---------------- | ---------- | ----------- | ----- |
| sparq (workspace) | `0.3`      | **0.3.3**   | `features = ["rdf-12"]` (RDF 1.2 / triple terms) |
| Oxigraph 0.5      | `0.3`      | **0.3.3**   | same minor, same patch |
| sparq-canon (only) | `0.2.4`   | 0.2.4       | a *separate, isolated* dep — the URDNA2015 bridge speaks `oxrdf 0.2`; it is internal to canonicalisation and does not touch the public term model |

The lone `oxrdf 0.2.4` in the tree (`sparq-canon`'s RDFC-1.0 bridge) is
deliberate and quarantined; it never appears in `sparq-core` / `sparq-engine`
public signatures. Your migration only ever sees `oxrdf 0.3.3` types.

## Store initialisation

Oxigraph builds a mutable `Store` you insert into; sparq parses a document (or a
batch of quads) into an immutable, fully-indexed `Graph` in one shot.

```rust
// Oxigraph
use oxigraph::{io::RdfFormat, store::Store};
let store = Store::new()?;                       // empty, mutable
store.load_from_reader(RdfFormat::Turtle, turtle.as_bytes())?;

// sparq
use sparq_core::Graph;
let mut graph = Graph::load_str(turtle, "turtle")?;  // parse + index in one call
// named graphs preserved (N-Quads / TriG / JSON-LD @graph):
let dataset = Graph::load_dataset(nquads, "nquads")?;
```

`Graph::load_str` folds named graphs into the default graph;
`Graph::load_dataset` preserves them as queryable named graphs. It also accepts
triple formats, which load into the default graph. An **unrecognised `format`
is an `Err`**. See [§ Format strings](#format-strings) for aliases and features.

## Quad insert / delete

Oxigraph mutates per-quad through a transaction. sparq applies a **batch delta**
through its overlay (`apply_delta`) — deletes first, then inserts, O(batch), no
index rebuild — or rebuilds via SPARQL Update.

```rust
// Oxigraph
store.insert(&quad)?;
store.remove(&quad)?;

// sparq — batch delta over the overlay (oxrdf Terms, same types)
use oxrdf::{NamedNode, Term};
let s = Term::NamedNode(NamedNode::new("http://ex/s")?);
let p = NamedNode::new("http://ex/p")?;            // predicate
let o = Term::Literal("o".into());
graph.apply_delta(&[[s, Term::NamedNode(p), o]], &[])?; // inserts, no deletes

// or via SPARQL 1.1 Update (rebuilds the immutable index, returns a new Graph)
let updated = sparq_engine::update(&graph, "INSERT DATA { <http://ex/s> <http://ex/p> \"o\" }")?;
// in place (delta overlay; no rebuild):
sparq_engine::update_in_place(&mut graph, "DELETE DATA { <http://ex/s> <http://ex/p> \"o\" }")?;
```

Deletes leave tombstones until `graph.compact()` or a reload. Compaction
keeps dictionary IDs stable. This is the right shape for ingest-then-query and
incremental top-ups, **not** for a high-churn transactional workload — that is an
Oxigraph strength sparq does not match.

## Query result processing (#1123)

This is the **biggest porting difference**. Oxigraph yields an iterator of
per-solution maps; sparq returns a single columnar `QueryResult { vars, rows }`.

```rust
// Oxigraph — iterator of QuerySolution, lookup by Variable/name
use oxigraph::sparql::{QueryResults, SparqlEvaluator};
let results = SparqlEvaluator::new()
    .parse_query("SELECT ?s ?o WHERE { ?s ?p ?o }")?
    .on_store(&store)
    .execute()?;
if let QueryResults::Solutions(solutions) = results {
    for sol in solutions {
        let sol = sol?;
        let s = sol.get("s");       // Option<&Term>, keyed by variable
        let o = sol.get("o");
    }
}

// sparq — columnar: a vars header + rows of positional Option<Term>
use sparq_engine::query;
let res = query(&graph, "SELECT ?s ?o WHERE { ?s ?p ?o }")?;
// res.vars : Vec<Variable>            — column order
// res.rows : Vec<Vec<Option<Term>>>   — one row per solution; None = unbound
let s_col = res.vars.iter().position(|v| v.as_str() == "s").unwrap();
for row in &res.rows {
    let s: Option<&Term> = row[s_col].as_ref();
}
```

The sparq shape is:

```rust
pub struct QueryResult {
    pub vars: Vec<oxrdf::Variable>,            // column header (order matters)
    pub rows: Vec<Vec<Option<oxrdf::Term>>>,   // None == unbound in that position
}
```

`sparq_engine::ask(&graph, sparql)` returns `Result<bool, String>`.
Use `construct` for CONSTRUCT, `describe` for DESCRIBE or
`sparq_engine::construct_or_describe(&graph, sparql)` for either.
All three return `Result<Vec<oxrdf::Triple>, String>`. For N-Triples,
`construct_ntriples` returns `Result<String, String>`.

For Oxigraph-style lookup by name, enable the `query-solution` feature of
`sparq-engine` and iterate `res.solutions()`. Each solution borrows a row,
so `sol.get("s")` returns an `Option<&Term>` without copying terms.
With default features, look up the column once in `vars` as above.

## Named graphs

Both stores model named graphs as a fourth quad position over the same `oxrdf`
terms. The difference is loading and querying:

```rust
// sparq — preserve named graphs at load, then GRAPH-aware SPARQL
let ds = Graph::load_dataset(nquads, "nquads")?;     // or "trig"
let res = query(&ds, "SELECT ?g ?s WHERE { GRAPH ?g { ?s ?p ?o } }")?;
```

`GRAPH <iri>` / `GRAPH ?g`, `FROM` / `FROM NAMED`, and `GRAPH` blocks in Update
all work over a dataset-loaded `Graph`. Note `Graph::len()` reports the
**default graph** only. For a dataset total, add the number of rows from
`SELECT ?g ?s ?p ?o WHERE { GRAPH ?g { ?s ?p ?o } }`. The
default-graph fold of `load_str` matches Oxigraph's behaviour when you load
quads into the default graph explicitly.

## Serialization

For the equivalent of Oxigraph's `store.dump_to_writer(format, …)`, enable
`serialize-rdf` on `sparq-engine`. The `sparq_engine::serialize` writers below
take a `&Graph` and return a `String`.

| Output | sparq function |
| ------ | -------------- |
| Turtle (default graph) | `serialize::graph_to_turtle(&g)` / `graph_to_turtle_pretty(&g)` |
| N-Triples | `sparq_engine::construct_ntriples(&g, sparql)` (result graph, no feature required) |
| N-Quads (whole dataset) | `serialize::graph_to_nquads(&g)` |
| TriG (whole dataset) | `serialize::graph_to_trig(&g)` / `graph_to_trig_pretty(&g)` |
| JSON-LD 1.1 (expanded / flattened / compacted) | `serialize::graph_to_jsonld(&g, form)` / `graph_to_jsonld_compact(&g, ctx)` |

The JSON-LD writers use `sparq-jsonld`. The CLI, HTTP server and WASM
`Store.serialize` binding expose different subsets of the writers.

## WASM compilation

sparq's `oxrdf 0.3.3` (and therefore Oxigraph 0.5's) pulls `rand` → `getrandom`
for blank-node id generation. On `wasm32-unknown-unknown` there is **no default
OS RNG**, so a wasm build of *any* crate in this family must select getrandom's
browser backend, exactly as Oxigraph's own wasm guidance requires. sparq's
`sparq-wasm` bundle does this with:

```toml
# the final bundle crate's Cargo.toml
getrandom = { version = "0.3", features = ["wasm_js"] }
```

```toml
# .cargo/config.toml (workspace root), for target wasm32-unknown-unknown
[target.wasm32-unknown-unknown]
rustflags = ['--cfg', 'getrandom_backend="wasm_js"', '-C', 'target-feature=+simd128']
```

With that in place the engine compiles to wasm32 cleanly. The published
`@sparq-org/sparq` npm package ships this prebuilt — for a JS migration you do not
touch the toolchain at all; see [`js/README.md`](../js/README.md). For
`sparq-solid` specifically, the wasm status (compiles; one runtime caveat) is
documented in [its README](../crates/sparq-solid/README.md#wasm-support).

### Format strings

`Graph::load_str` and `load_dataset` accept these case-sensitive strings.
The raw WASM `Store.load` shares the aliases for formats in its build.
The TypeScript `SparqStore` wrapper uses the first name in each supported row.

| Format | Accepted strings |
| ------ | ---------------- |
| Turtle | `turtle`, `ttl`, `text/turtle`, `application/turtle` |
| N-Triples | `ntriples`, `n-triples`, `nt`, `application/n-triples` |
| N-Quads | `nquads`, `n-quads`, `nq`, `application/n-quads` |
| TriG | `trig`, `application/trig` |
| JSON-LD | `jsonld`, `json-ld`, `application/ld+json` (opt-in `jsonld` feature) |
| RDF/XML | `rdfxml`, `rdf-xml`, `application/rdf+xml` (`sparq-core` with `rdfxml` only) |

## What sparq does NOT replace

Being honest about the boundary so a migration does not hit a wall:

- **No Oxigraph-style transaction API.** For durable storage, enable
  `mmap` on `sparq-core` and use `Graph::open_or_create(dir, &seed)`.
  The server also supports `--persist DIR`.
- **Lean WASM omits `REGEX` / `REPLACE`.** The `regex` feature is on by default
  in `sparq-engine` and enabled in the npm bundles. For a custom WASM build,
  enable it with `--features regex`.
- **Federated `SERVICE`** is native-only and not exposed at the JS/WASM wrapper
  layer.
- The **delta overlay is not a transaction manager** — it is an append-only
  optimisation for incremental load, not concurrent multi-writer isolation.

If those are load-bearing for your project, keep Oxigraph for the storage layer
and use sparq for the load-once / query-many analytical path — the shared
`oxrdf 0.3.3` term model means quads cross the boundary for free.

## See also

- [`js/README.md`](../js/README.md) — the JavaScript/WASM API surface.
- [`skills/javascript-wasm/SKILL.md`](../skills/javascript-wasm/SKILL.md) — the
  WASM `Store` / `SparqStore` reference (init, format strings, errors, `.free()`).
- [`crates/sparq-solid/README.md`](../crates/sparq-solid/README.md) — Solid Pod
  access control (WAC/ACP), incl. its wasm-support status.
- #1123 (result-shape adapter), #1124 (oxrdf alignment), this guide (#1128).
