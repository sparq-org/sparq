# Facet counts against SPARQL

This benchmark asks for the same facet counts in three ways: with `sparq_introspect::facets`, which also
answers `POST /facets`, and with SPARQL in two forms.

- `queries` sends one query for each distribution, with `ORDER BY` and `LIMIT`, like a client that shows the
  most frequent values.
- `grouped` asks for all counts with one `GROUP BY ?p ?v` and ranks them itself.

```sh
cargo run -p sparq-introspect --release --example facet_bench -- --smoke
cargo run -p sparq-introspect --release --example facet_bench
cargo run -p sparq-introspect --release --example facet_bench -- --subjects 1000000
```

Before a scenario is timed, the three answers must be the same. Only `queries` may keep other values among
those with the same count, because the text of a term sorts differently from the term.

A row holds the scenario, the way, the number of matching subjects and the median time in microseconds. The
graph is generated and always the same. `facets` uses one thread, and a query uses the engine's pool. Set
`RAYON_NUM_THREADS=1` to compare them on one thread. Compare times only from one run on an idle machine.
