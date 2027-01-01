# sparq-engine-serialize

The RDF **writer matrix** for [`sparq-engine`] — Turtle, TriG, N-Quads, and JSON-LD 1.1
(expanded / flattened / compacted / framed). Turtle and TriG also support streaming.

> **Internal, unstable crate.** This is seam 1 of the staged `sparq-engine` facade split
> (RFC `research/engine-split-rfc.md` §4 Option A / §7 Phase A1, bead `sq-6vshe.4`). It is
> published to crates.io only to satisfy `sparq-engine`'s dependency closure and has
> **no stability guarantee of its own**. Depend on the
> re-export **`sparq_engine::serialize`** — its public API and the `serialize-rdf` /
> `streaming-serialization` feature names are unchanged by the split.

[`sparq-engine`]: ../sparq-engine

## 🚀 Quickstart

```rust
// Consume it through the facade — never depend on this crate directly.
// (sparq-engine, features = ["serialize-rdf"])
use sparq_core::Graph;
use sparq_engine::serialize::{graph_to_turtle, graph_to_nquads, graph_to_jsonld, JsonLdForm};

let g = Graph::load_str("<http://ex/s> <http://ex/p> \"o\" .", "turtle").unwrap();

let ttl = graph_to_turtle(&g);          // Turtle with @prefix compaction
let nq = graph_to_nquads(&g);           // default graph, so no fourth term
let jsonld = graph_to_jsonld(&g, JsonLdForm::Expanded);  // JSON-LD 1.1

assert!(ttl.contains("<http://ex/s>"));
assert!(nq.ends_with(".\n"));
assert!(jsonld.starts_with('['));
```

## ✨ Features

- **Turtle / TriG** — `write_turtle` / `write_trig` with `@prefix` compaction,
  predicate-object lists, `a` for `rdf:type`, and correct literal /
  IRI / blank-node escaping; plus emission-order-independent `*_pretty` variants.
- **N-Quads** — `write_nquads`, N-Triples term syntax (oxrdf `Display`, byte-stable) with
  a fourth term for named graphs.
- **JSON-LD 1.1** — a native writer (`graph_to_jsonld` / `write_jsonld`)
  emitting the **expanded**, **flattened**, or prefix-only **compacted** document form
  (`JsonLdForm`) straight from the triples, plus indented `*_pretty` output. Full W3C **Compaction**
  (`write_jsonld_compact`) and **Framing** (`write_jsonld_framed`) run `from_rdf` followed
  by compaction or framing in the `sparq-jsonld` crate's document-level
  pipeline — the same algorithms its W3C `compact` / `frame` conformance lanes measure — under
  the deny-by-default `NoopLoader`, so a remote `@context` IRI is never fetched. Both
  return the expanded document if the processor rejects the context or frame.
  The `Json` AST is single-sourced in `sparq-jsonld` too.
- **`serialize-rdf`** *(feature, off by default)* — gates the whole matrix. When off, the
  crate exports no writers. Its dependencies on `sparq-core` and `oxrdf` remain.
- **`streaming-serialization`** *(feature, implies `serialize-rdf`)* — adds
  `write_turtle_streaming` / `write_trig_streaming` that render one subject block at a
  time into a `std::io::Write` without materialising the whole rendered string (what
  `sparq-cli dump … turtle|trig` uses under its `streaming-serialization` feature).
  Output matches the buffered bytes when each subject's triples are contiguous within
  each graph, as they are in the `graph_to_*` wrappers.

### Opt-in by construction

`sparq-engine` and `sparq-wasm` leave `serialize-rdf` off by default. Both `sparq-cli`
and `sparq-server` enable it through their default `jsonld` feature. The crate is
`#![forbid(unsafe_code)]`.

## 📚 Learn more

- Facade + public surface: [`sparq-engine`] (`sparq_engine::serialize`).
- Split design + seam map: `research/engine-split-rfc.md` (bead `sq-6vshe.4`).
- Data-format serialization surface: `skills/data-formats/SKILL.md`.
- Turtle: <https://www.w3.org/TR/turtle/> · JSON-LD 1.1: <https://www.w3.org/TR/json-ld11/>

## License

MIT © the sparq authors.
