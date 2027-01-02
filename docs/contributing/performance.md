# Performance checks and reporting

Do not bake benchmark numbers (MB/s, ×-faster, recall, gate counts, latencies) into markdown.
Reference the **generated structured data** instead (the benchmark harnesses emit JSON;
CI publishes results). If you cite a number, cite where it was generated.

## Deterministic and timing metrics

**Perf gate — deterministic strict, timing advisory (`scripts/perf-gate.py`, sq-dzfu/sq-perf).**
The perf ratchet hard-gates the **DETERMINISTIC** metrics (integer byte counts — `store_bytes_per_triple{,_small}`,
`dict_bytes_per_term`, `wasm_bundle_bytes`) strictly against the committed best-ever floor
in `bench/perf-baseline.json`: any value past its band fails (exit 2). The **TIMING**
metric (`parse_ns_per_byte`, wall-clock-derived) is **ADVISORY / non-blocking** — it is
still measured, still warned-on loudly (a band trip prints a prominent `WARNING (advisory, non-blocking)`
with the reading + band), and still tracked/published on the dashboard, but a timing-only
regression contributes **exit 0** and never fails the run. Reason: shared GitHub-runner
wall-clock variance exceeds any useful band even with the best-of-N re-measure — `parse_ns_per_byte`
flapped the merge train repeatedly (it tripped on main, was "fixed" by raising the floor
to the series median in #133, then flapped *again* on unrelated PRs like #130, an MPC-only
change that touches zero parsing code) because the published `parse_ns_per_byte` series
(the dashboard / `bench/perf-baseline.json` history) spans a band wider than any useful
threshold. The best-of-N re-measure (`ci-bench.sh --parse-only`, up to K reads, keep the
min) still runs to squeeze the *tracked* number toward the true cost, but its outcome
is advisory. The deterministic-vs-timing split is data-driven from each metric's `mode`
(`noise`=timing/advisory, else deterministic/hard), not a hard-coded name list; a mixed
run exits 2 (the deterministic fail dominates) while still emitting the timing advisory.
Result: CI-runner timing noise never blocks a merge (we removed the false-positive merge-block,
not the visibility), real deterministic regressions are still caught.
