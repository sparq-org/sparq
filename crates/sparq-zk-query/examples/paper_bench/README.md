# Noir query paper benchmark

Build and run the Rust example from the repository root with the release profile.
Provide the pinned Nargo and Barretenberg binaries through `PATH` or
`SPARQ_NARGO` and `SPARQ_BB`. The Linux harness uses GNU time and writes
JSONL to an existing parent directory outside the repository.

```sh
cargo run --release -p sparq-zk-query --example paper_bench -- --smoke --out /tmp/sparq-paper-smoke.jsonl
cargo run --release -p sparq-zk-query --example paper_bench -- --suite solid-targets --out /tmp/sparq-paper-solid.jsonl
cargo run --release -p sparq-zk-query --example paper_bench -- summarize /tmp/sparq-paper-solid.jsonl --out /tmp/sparq-paper-summary.json --md /tmp/sparq-paper-summary.md
```

Use `--suite` to select `running-example`, `issuer-scoped`,
`issuer-scoped-capacity`, `solid-targets`, `catalogue-n0`,
`catalogue-consumer` or `scaling`. Use `--case` (a comma-separated list) to narrow the selection and `--reps` to set the
repetition count. `--resume` skips successful repetitions. A fresh working
directory isolates the compiled program and key for each repetition.
`--compile-once` reuses the prepared program across repetitions and across
consecutive cases with the same plan hash; `compile_cache` marks each record
`cold` or `reused`. After restarting
a partial run the first pending repetition creates a new prepared program.
`--crs` selects the native CRS cache. The harness fetches its pinned prefix
and any additional points required by the circuit over HTTPS. `--zk` selects
the local Noir library tree.

`issuer-scoped` runs the issuer-scoped lender query (an `ASK`) and a `SELECT`
variant over bank record credentials in control cases: a covering record with
and without a returned payment, a return outside the period, no bank record, a
stale record, a wrong period, account or issuer, a record without the
completeness statement, a record signed by another trusted issuer that claims
the bank, and overlapping records. All controls share one set of public bounds,
so each query has one program. `issuer-scoped-capacity` probes those bounds
with more records, payments and rows to find the first refused input; run it
with `--host-only`. The verified-issuer pattern reads the default graph unless
`--issuer-graph IRI` (or `SPARQ_BENCH_ISSUER_GRAPH`) names the reserved graph.
Records add the occupied quads, each table's capacity and the host-interpreted
row count of each intermediate table.

Scaling emits one record per configuration with compilation and gates
measurements. `--creds`, `--quads` and `--rows` select the axes.
`--prove-scaling` enables proofs up to the default dyadic size threshold.
`--prove-upto-log2` enables proofs and sets that threshold. Eligible
configurations use a fresh compiler for the proof lane after the gates pass.
`--host-only` checks fixture admission and answers and records the proof lane
as skipped.

The `sparq.noir-paper-bench.v1` schema records the query, request bounds and
envelope, answer checks, outcome and machine context per repetition.
The `answer_check` field records `exact` for boolean or ordered answers,
`unordered` for row multiset equality, or `unordered-slice-subset` for
unordered `LIMIT` or `OFFSET` queries, where a match requires the expected
variables and row count and a sub-multiset of the unsliced engine rows.

Each `tool_calls` entry names its enclosing host phase. Tool durations sum within
a stage and its peak RSS is the maximum across its calls. The compile stage of
a cold record includes the driver's repeated calls to Nargo. Reused records
put those calls in `cached_compile`. The gates pass during cold preparation
sizes the CRS before key generation. The `crs_setup` stage measures the size
check and any cache extension. The prove stage includes the driver's
`bb prove --write_vk` call. Subtract the calls tagged `prepare`,
`prove` or `verify` from the corresponding host total to study host overhead.
The summary groups successful records and lists other outcomes with reasons.
Proof records add the encoded presentation size beside the raw proof size, and
`environment.proving_configuration` states the Barretenberg flags, the
verifier target and zero-knowledge setting, the CRS source and the dataset
commitment and salt handling.

To enable `--node-verify`, install the locked Node dependencies and run
`node js/zk-query/scripts/build.mjs` to generate the bindings, runtime and
pinned CRS. This verification uses the package's bb.js backend on the raw
native proof and records initialization and verification separately.

To benchmark the published Node API, also run `build-circuits.mjs` with
`--cache` pointing outside the repository. Set `SPARQ_NARGO` and `SPARQ_BB`
to the pinned binaries and keep catalogue builds serial. Run the Node wrapper
with `--backend native` or `--backend wasm`.

```sh
node js/zk-query/scripts/paper-bench.mjs --backend native --out /tmp/sparq-paper-node.jsonl
```

The `sparq.noir-paper-bench-node.v1` schema records one proof attempt per
child process, with separate per-entry gates records. It includes both GNU
time's peak RSS for the process tree and Node's own peak RSS. Use `--only`
to select catalogue names and `--resume` to reuse successful records.
