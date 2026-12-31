<!-- [OPUS-4.8] sq-i6du2.7 (epic sq-i6du2, #1613). Written while Fable unavailable; flag for re-review when Fable returns. -->
# bench/ac — access-controlled-query benchmark harness

Runs the **WAC / ACP / ODRL** access-controlled-query benchmark: for every use-case
dataset the `sparq-acbench` crate generates, it re-checks the generator's
by-construction expected output against the crate's shared procedural oracle. Design +
workload taxonomy: `research/ac-query-benchmark.md` (§2–§3). Substrate crate (generators
+ workload/oracle engine): `crates/sparq-acbench`.

Standalone cargo project (own `[workspace]` table, same isolation pattern as `bench/parse`
+ `bench/dict`): the `ac-bench` driver path-depends on the dev-only crate `sparq-acbench`
and **links no engine crate**, so the oracle is structurally independent of the system
under test. `Cargo.lock` is committed for reproducible `--locked` builds; `target/` is
gitignored.

## Run

```sh
# Fixed-seed smoke run with both the oracle and live drivers
bench/ac/run.sh --smoke

# Larger deterministic run
bench/ac/run.sh --sf 10
```

The oracle driver streams a per-suite TSV table (`suite<TAB>lane<TAB>model<TAB>status<TAB>detail`)
plus a pass/fail/skip summary, and is **fail-closed**: any W1/W2/W3 mismatch against the
by-construction oracle makes the driver exit non-zero, and `run.sh` propagates that exit.
It is also registered as the `ac-oracle` suite (`bench/benchmarks.d/ac-oracle.toml`) and runs under
`scripts/bench/run-all-benchmarks.sh --only ac-oracle`. The driver defaults to `--sf 1`.
`ACBENCH_SMOKE=1` selects smoke mode when no driver arguments are given.
`scripts/ci-bench.sh` does not run this suite.

## Lanes

| lane | what it checks | here |
| --- | --- | --- |
| **W1** | per-request decision agreement (oracle re-evaluated over the intent table == the generator's expected decision) | runs |
| **W2-oracle** | result-set: the rows the generator promises for its queries == all solutions ∩ those the oracle lets the agent see. `crates/sparq-acbench/tests/queries.rs` compares the promised rows with the answers of Oxigraph | runs |
| **W3** | ACL-write churn: a grant that survives a revoke (a stale grant) flips the expected `Deny` and fails the lane | runs (every step, on top of the writes before it) |
| **W2-live** / **W2-queries** / **W4-query** | the real `query_as` output, for single resources and for the generator's queries, + the concurrency query sub-lane | **Skipped-with-reason** — engine-linked, run by `bench/ac/live/` (bead **sq-kvvcl**) |
| **overhead (A/B/C)** | ODRL-gated vs unguarded query-eval cost: materialization sweep / steady-state `query_as` vs plain-engine per-query latency (identical result sets asserted) / `refresh_odrl_grants` churn | `bench/ac/overhead/` — opt-in via `run.sh --overhead` (bead **sq-hmd7l.44**); registered as `ac-odrl-overhead` |

A use-case generator that is not yet implemented (its `generate` `todo!()`s) is
**Skipped-with-reason** for its whole suite, never counted as a pass. Every disagreement
fails, including the ones on ODRL embargoes: generators and oracle decide at the same
pinned instant.

## Honesty

Every wall-clock line the driver prints is **advisory + NON-CANONICAL** on a shared work
box (the QUIET-BOX convention in `bench/CATALOG.md`); no number here is committed to
markdown. The load-robust contract is the deterministic fail-closed oracle exit code.
