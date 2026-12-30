# SPARQL features

One small query or update for every construct of SPARQL that
[`bench/operators`](../operators/queries) does not use: named graphs, `FROM`, the functions, triple
terms and the update operations. `crates/sparq-bench/tests/sparql_features.rs` compares both
directories with the parser's own list of constructs. It fails when one has no file here and no
reason in its `ELSEWHERE` list, and when sparq and Oxigraph give different numbers of rows.

```sh
cargo build --release -p sparq-cli -p sparq-bench
./target/release/sparq-bench dump-quads 2000 /tmp/features.nq
./target/release/sparq-cli bench /tmp/features.nq nquads bench/sparql-features/queries 3
./target/release/sparq-cli bench /tmp/features.nq nquads bench/sparql-features/updates 3
```

The rows of an update are the triples in all graphs after it. The first line of each file describes
it on the dashboard.

To add a file, write it, add its rows to `expected-rows.tsv`, and run
`python3 scripts/gen-metric-labels.py` and `cargo test -p sparq-bench --test sparql_features`.
