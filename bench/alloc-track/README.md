# Allocation counts and live heap

This standalone Rust project wraps the system allocator in the benchmark
executable. The engine and CLI keep their own allocators.

```sh
cargo run --locked --release --manifest-path bench/alloc-track/Cargo.toml --bin alloc_track -- --operators-only --scale 2000 --iters 3
cargo test --manifest-path bench/alloc-track/Cargo.toml
```

## Operator measurement

The harness builds a fixed synthetic graph and uses a single Rayon worker.
Each query in [the operator suite](../operators/queries/) gets a warmup.
Each subsequent call starts with fresh counters and includes parsing and
result construction. SELECT and ASK use `query`. CONSTRUCT and DESCRIBE
use `construct_or_describe`.

The tab-separated output has these columns.

| Column | Meaning |
| --- | --- |
| `op` | Query file stem |
| `allocs` | Successful allocations, zeroed allocations and reallocations in one call |
| `peak_bytes` | Highest additional live heap above the start of a call, across measured calls |
| `rows` | Result rows or produced triples |
| `status` | `ok` for an accepted query |

Different row counts or allocation counts between trials fail the run.
Peak live heap can differ even when both counts agree.

`--scale` sets the number of entities. `--iters` includes the warmup and
must be at least two. `--smoke` uses a smaller graph and a single measured call.
Omit `--operators-only` to include a separate graph-load row for local analysis.

## Retrieval measurement

```sh
RAYON_NUM_THREADS=1 SPARQ_STORE_PROFILE=raw cargo run --locked --release --manifest-path bench/alloc-track/Cargo.toml --example retrieval
```

The example measures schema discovery, similarity search, and a question that
requires a parser repair against a fixed graph. A local stub supplies both replies.
It also counts DiskANN index construction and search separately on seeded vectors.
The checks compare graph profiles, ranked neighbours, query bindings, and the
search results against an exhaustive scan. Setup, warmup, and answer checks
are outside the counters. Each operation must repeat its allocation count.

## Cross-commit tracking

[ci-bench.sh](../../scripts/ci-bench.sh) runs both workloads and checks every
operator against [expected-rows.tsv](expected-rows.tsv). The fixture covers the
fixed allocation corpus independently of the scale used for latency tests.
A missing, duplicate or unexpected query also fails the run.

The [performance baseline](../perf-baseline.json) ratchets `op_allocs_total`,
the sum of one allocation count per query. The full run also tracks each
query's count and peak heap, and the largest query peak across the suite.
The graph load and warmups never contribute to these metrics.
Each retrieval operation has a separate floor, so a saving in one cannot
hide a regression in another.

To cross-check the row fixture with the release CLI, run from the repository root.

```sh
cargo build --release -p sparq-cli -p sparq-bench
bin="${CARGO_TARGET_DIR:-target}/release"
"$bin/sparq-bench" dump 2000 /tmp/op.nt
"$bin/sparq-cli" bench /tmp/op.nt ntriples bench/operators/queries 1 materialize | cut -f1-2
```
