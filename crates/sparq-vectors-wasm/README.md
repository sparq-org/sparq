# sparq-vectors-wasm

[Vector search](../sparq-vectors/README.md) in the browser, using an exact cosine scan.
The workbench and capability demo load this workspace-only bundle on demand.
The in-memory `VectorStore` stays in its build phase. No files or approximate index
are needed.

## 🚀 Quickstart

Run `npm run build:vectors-wasm` in `js/`. Serve the generated `pkg/` files together.

```js
import init, { VectorDataset } from "./sparq_vectors_wasm.js";
await init();

const data = new VectorDataset(`
  @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
  <urn:a> rdfs:label "Oak Park" .
  <urn:b> rdfs:label "Oak Parks" .
`, "turtle");
try {
  data.embedLabels(64); // This compares spelling, not meaning.
  console.log(data.nearest("urn:a", 1));
  data.loadVectors('{"urn:a":[1,0],"urn:b":[0.9,0.1]}');
  console.log(JSON.parse(data.query(`
    PREFIX vec: <http://sparq.dev/vec#>
    SELECT ?iri ?score { (?iri ?score) vec:search (<urn:a> 1) }
    ORDER BY DESC(?score)
  `)));
} finally {
  data.free();
}
```

## ✨ Features

- `new VectorDataset(data, format)` reads Turtle, N-Triples, TriG or N-Quads once.
  Use `turtle`, `ntriples`, `trig` or `nquads`. All graphs contribute to one graph.
- `embedLabels(dimension)` replaces the active vectors with `HashEmbedder` hashes
  and returns the number of embedded IRIs. This compares spelling, not meaning.
- `loadVectors(json)` accepts a nonempty JSON object string mapping absolute IRIs to nonempty
  arrays of finite `f32` values. All arrays must have the same length. Duplicate keys,
  all-zero vectors, bad IRIs and invalid components throw an error naming the entry.
  The result is an object `{dimension, loaded, notInData}`. Unknown IRIs are counted
  and left out of the search.
- Each successful load replaces the previous set. A failed load leaves it intact.
  The limit is 4,194,304 components across all entries, including unknown IRIs.
- `nearest(iri, k)` returns `{iri, label, score}` objects, best first, excluding the
  seed. Labels may be `null`. Ties at the cutoff follow the native N-Triples order.
- `query(sparql)` returns SELECT or ASK answers as SPARQL Results JSON strings.
  Read ordinary triples before loading vectors. After a load, `vec:nearest` returns
  resources and `vec:search` also binds scores. Use `ORDER BY` for ordered rows.
- `free()` releases the graph and its active vectors.

## 📚 Learn more

- [Vector search guide](../../skills/vector-search/SKILL.md) covers the predicate
  syntax, label selection and native index options.
- [Native tests](src/tests.rs) and [wasm tests](tests/web.rs) exercise the browser API
  and compare sample answers with the underlying crate.

## License

[MIT](../../LICENSE).
