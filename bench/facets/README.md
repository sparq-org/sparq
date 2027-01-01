# Facet counts against SPARQL

This benchmark asks for the same facet counts in three ways: with `sparq_introspect::facets`, which also
answers `POST /facets`, and with SPARQL in two forms.

- `queries` sends one query for each distribution, with `ORDER BY` and `LIMIT`, like a client that shows the
  most frequent values. Predicate totals are fetched in full to calculate omitted counts.
- `grouped` asks for all counts with one `GROUP BY ?p ?v` and ranks them itself. When only selected
  properties are requested, it gets predicate totals and types separately.

Both SPARQL variants also query the candidate count.

```sh
cargo run -p sparq-introspect --release --example facet_bench -- --smoke
cargo run -p sparq-introspect --release --example facet_bench
cargo run -p sparq-introspect --release --example facet_bench -- --subjects 1000000
```

Before timing, the benchmark compares candidate counts, type and predicate rankings, object values
and omitted counts. Numeric histograms are outside this comparison. The direct and grouped answers
must match exactly. SPARQL orders terms differently from their N-Triples text, so `queries` can select
different object values only when an equal-count group crosses the limit. The check uses the complete
grouped ranking to verify each substitute and reject duplicates. A tie entirely inside the limit
allows no substitutions.

A row holds the scenario, the way, the number of matching subjects and the median time in microseconds. The
graph is generated and always the same. `facets` uses one thread, and a query uses the engine's pool. Set
`RAYON_NUM_THREADS=1` to compare them on one thread. Compare times only from one run on an idle machine.
