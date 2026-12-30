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
`issuer-scoped-capacity`, `issuer-scoped-negative`, `issuer-scoped-universal`,
`issuer-signing`, `solid-targets`, `catalogue-n0`, `catalogue-consumer` or
`scaling`. Use `--case` (a comma-separated list) to narrow the selection and
`--reps` to set the repetition count. `--resume` skips successful repetitions
and recorded negative-control and scaling-probe refusals of this schema revision.
A fresh working directory isolates the compiled program and key for each repetition.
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
with `--host-only`. The verified-issuer pattern always reads
`GRAPH <https://w3id.org/sparq/vcq#verifiedIssuers>`. The compatibility options
`--issuer-graph IRI` and `SPARQ_BENCH_ISSUER_GRAPH` accept only that IRI.
Omitting both uses the same graph. Each credential has its own named graph
and the default graph merges their claims.
Records add the occupied quads, each table's capacity and the host-interpreted
row count of each intermediate table. The manifest supplies the intended input
and purpose of each control. The capacity manifest runs host admission and
marks the first refusal observed for each query and resource.

```sh
paper_bench manifest --suite issuer-scoped --out "$out/issuer-scoped.manifest.json"
paper_bench manifest --suite issuer-scoped-capacity --out "$out/issuer-scoped-capacity.manifest.json"
```

`issuer-scoped-negative` submits altered covering-returned ASK witnesses to
the native circuit tools and checks honest proofs against public inputs with
altered request digest or dataset commitment words. It records the rejection
stage, the `bb verify` diagnostic, and the presentation verifier's outcome.
An accepted alteration is recorded and makes the command exit unsuccessfully.
Use `--reps 1`. `issuer-scoped-universal` runs the overlap controls with an ASK
that requires a qualifying record and rules out returned payments in every
qualifying record. It records the engine answer even when circuit admission
refuses the query.
Use `--signature-mode hidden|revealed` (default `hidden`) for the authenticated
proof lane of `issuer-scoped` and `issuer-scoped-universal`.

For a true ASK proof use `--suite running-example --case q1-true-n1 --reps 1`.
The original Q3 IDs `q3-refusal-n1`, `q3-refusal-n2` and `q3-refusal-n4`
now measure CONSTRUCT. The harness checks the canonical N-Triples graph
against the payment fixture and `sparq-engine`. Use the record's `status`
to classify a run. Q5 records the query method's STRSTARTS refusal.

In `running-example`, join the unscoped ASK, duplicate-preserving SELECT and
numeric FILTER records to the zkVM sweep on `matched_configuration`, which
uses the shared query filename stem and credential count. Use
`matched_claims: true` to select the settled, non-envelope fixtures. Each
record states whether a disclosed baseline was measured for these credentials.

Scaling emits one record per configuration with compilation and gates
measurements for FILTER, NOT EXISTS and SUM. `--creds`, `--quads` and `--rows`
select the axes. The sweep interleaves templates as it grows the bounds, so a
run cut short after the first set of bounds still covers every template.
Unfiltered sweeps also probe the first refused public bounds
and the first oversized object IRI under the widest opening profile.
`--prove-scaling` enables proofs up to the default dyadic size threshold.
`--prove-upto-log2` enables proofs and sets that threshold. Eligible
configurations use a fresh compiler for the proof lane after the gates pass.
`--pinned-crs-only` is off by default. Enable it to refuse circuits whose
dyadic domain exceeds the pinned G1 reference string and emit the first such
domain as a separate capacity probe.
`--host-only` checks fixture admission and answers and records the proof lane
as skipped.

`issuer-signing` uses the quad bounds in the Node catalogue as credential
sizes. `signing_s` measures Schnorr signing of the canonical suite message.
`issuance_s` includes canonicalization, commitment construction and signing.
Run it without proof tools.

`paper_bench corpus --out FILE --resume` checkpoints one JSON object per
shared conformance case in a report with totals. It runs the generated
circuit on supplied RDF cells and checks the interpreter against the engine
and any fixture result. The circuit lane omits credentials and proof generation.
`--limit` caps circuit attempts per invocation. `--case-timeout` bounds each
Nargo compile or execute subprocess. `--host-only` runs the oracles and
records the circuit lane as not attempted. Use the same frozen checkout and
output path when resuming.

The `sparq.noir-paper-bench.v1` schema records the query, request bounds and
envelope, answer checks, outcome and machine context per repetition.
Revision 3 requires agreement with the expected answer and the independent
`sparq-engine` evaluation. The holder approves the exact fixture plan and
row buckets. The public statement binds the complete canonical result.
Revealed mode also binds each credential's signed message, key, verification
method and issuer. The summary separates signature modes and measurement
scopes. A gates-only record can establish a gate count. A skipped proof,
failed verification or mismatched answer never counts as a successful proof.

Revision 2 added the build commit and dirty flag from
`SPARQ_BENCH_BUILD_COMMIT` and `SPARQ_BENCH_BUILD_DIRTY` supplied at build
time. Use `true` or `false` for the flag. Unset values are JSON null.
`environment.git_commit` is the invocation checkout's HEAD.
`circuit_library` records the Git commit and source-tree dirty state at
`--zk`. Its SHA-256 covers the local compiler dependencies in
`noir-query/core`, `compose/compose_core` and `dual-leaf-v2` as staged by
the query compiler. It hashes regular `Nargo.toml` and `.nr` files in
relative-path order, with each UTF-8 path and file body prefixed by its
big-endian length as a u64. Generated `target` directories are excluded.
`program_sha256` hashes the exact ACIR JSON bytes read by Barretenberg.
`vk_sha256` hashes the locally derived verification key bytes.
`credential_details` includes the signed issuer claim and the signer IRI
when the fixture policy identifies the signing key. Excess credentials
have a null quad bound.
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
The summary groups successful records and lists other outcomes with stages and
reasons. Its median and quartiles linearly interpolate between adjacent sorted
samples at the percentile rank scaled to the sample count minus one. The
scaling summary lists proved inputs for which no proved configuration meets
or exceeds every bound and exceeds at least one.
Proof records add the encoded presentation size beside the raw proof size, and
`environment.proving_configuration` states the Barretenberg flags, the
verifier target and zero-knowledge setting, the CRS source and the dataset
commitment and salt handling.
`host_verify_s` includes the full native answer-presentation check and process
startup for the proof verifier. `native_verify_s` covers the native proof
subprocess. `peak_rss_scope` describes the maximum GNU time RSS across measured
tool subprocesses. Concurrent process RSS is never added together.

To enable `--node-verify`, install the locked Node dependencies and run
`node js/zk-query/scripts/build.mjs` to generate the bindings, runtime and
pinned CRS. This verification uses the package's bb.js backend on the raw
native proof and records initialization and verification separately.

To benchmark the published Node API, also run `build-circuits.mjs` with
`--cache` pointing outside the repository. Set `SPARQ_NARGO` and `SPARQ_BB`
to the pinned binaries and keep catalogue builds serial. Run the Node wrapper
with `--backend native` or `--backend wasm`. Build the Rust example first
so the runner can compare the actual signed claims with `sparq-engine` outside
the proving and verification timers. It looks under `CARGO_TARGET_DIR`
(default `target`), first in `release/examples` and then in `debug/examples`.
The paper suite keeps its original fixture set and excludes the later
`released-bindings` and `bgp-poseidon2` catalogue entries.

```sh
node js/zk-query/scripts/paper-bench.mjs --backend native --out /tmp/sparq-paper-node.jsonl
```

The `sparq.noir-paper-bench-node.v1` schema records one proof attempt per
child process, with separate per-entry gates records. `node_verify_ms` in
this wrapper measures Node's full `verify` call on the answer presentation,
including backend initialization. `presentation_bytes` measures the UTF-8 JSON
presentation. The wrapper records both GNU time's maximum RSS and Node's own
peak RSS. Use `--only` to select catalogue names and `--resume` to reuse
successful records.
