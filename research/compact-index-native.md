# Native compact indexes

[Memory study](memory-per-triple-2026-07.md) · sq-7d3dj.32.3 · [CLI guide](../skills/cli/SKILL.md)

## Decision

Use `compact-index` when the raw graph heap limits what fits in memory and the
queries you serve tolerate the latency trade-off. Keep the six-index native
default for general use. The WebAssembly build already uses the compact set.

Each raw index stores the same distinct triples as rows of three dictionary
IDs. [The store](../crates/sparq-core/src/store.rs) builds SPO for subject
and subject–predicate prefixes, POS for predicate and predicate–object, and
OSP for object and object–subject. An unbound pattern can scan SPO and a
fully bound pattern can use the whole key. Dropping SOP, PSO and OPS leaves
every pattern covered, but changes which orders a scan can deliver.

For example, `?s <urn:p> ?x` and `?s <urn:q> ?y` can both arrive in subject
order under PSO. With POS they arrive in object order. A join on `?s` may
need hashing or sorting, and some count shortcuts are unavailable. Without
PSO, the planner also estimates distinct subjects per predicate from the
triple count. Timings alone cannot identify which plan change caused a delta.

## Native comparison

The compact build used less store memory, graph heap, post-load RSS and
peak RSS during load on every input. Dictionary and cache sizes stayed the
same. All queries completed and returned matching counts across builds.

The table compares compact with the native default on the same source
revision, using raw encoding and the control rule below. The time column
sums query latencies within a run. Query IDs refer to the WatDiv templates
and operator filename prefixes. Unlisted latency changes were inconclusive.

| Suite and input | Graph heap | Total query time | Slower queries | Faster queries | Empty results |
|---|---|---|---|---|---|
| WatDiv SF10 (~1M triples) | Lower | Slower | C2, C3, F1–F4, L2–L4, S1–S7 | None | C1, C2, F1, F3, F4, L1, S4, S6, S7 |
| WatDiv SF100 (~10M triples) | Lower | Slower | C2, C3, F2, F3, L2–L4, S1–S7 | F1 | C2, F1, L1, L3, S4, S7 |
| Operators (~1M triples) | Lower | Inconclusive | q06, q11, q15, q16, q25 | q10 | None |
| Operators (~10M triples) | Lower | Slower | q06, q11, q15, q25 | q10, q23 | None |

WatDiv's shared-subject joins were particularly sensitive. C3 and the
nonempty stars S1, S2, S3 and S5 slowed at both scales. Interpret F1 and
S7 with care because they always returned empty results on these inputs.
The triangle query q04 dominated operator time. Check individual queries
even when the total is inconclusive. OPTIONAL (q06), IN (q11), GROUP BY
with HAVING (q15) and the subquery (q25) slowed at both scales, while the
string filter (q10) ran faster.

The index rows account for only part of the graph heap. `store_b_per_triple` includes
predicate statistics and `heap_b_per_triple` also includes the dictionary
and caches. Use the latter to size the graph, and allow additional memory
for process overhead, loading and query execution. Comparing just the raw
index payload to a different engine's total memory would be misleading.

## Reproduce

Use the same release toolchain, allocator, machine and worker count for both
executables. From the repository root, prepare the binaries and inputs outside
the source tree.

```sh
set -eu
work=$(mktemp -d)
bin=${CARGO_TARGET_DIR:-target}/release
cargo build --locked --release -p sparq-cli
cp "$bin/sparq-cli" "$work/default"
cargo build --locked --release -p sparq-cli --features compact-index
cp "$bin/sparq-cli" "$work/compact"
cargo build --locked --release -p sparq-bench
"$bin/sparq-bench" dump 125000 "$work/operators-10.nt"
"$bin/sparq-bench" dump 1250000 "$work/operators-100.nt"
mkdir "$work/watdiv-q"
cp bench/watdiv/queries/*.rq bench/watdiv/queries-heavy/*.rq "$work/watdiv-q/"
```

Use the `dataset.nt` members of the [WatDiv scale factor 10 and 100
archives](https://github.com/comunica/comunica-performance-assets) as
`$work/watdiv-10.nt` and `$work/watdiv-100.nt`. These are independent
generations of [WatDiv](https://dsg.uwaterloo.ca/watdiv/) (Aluç, Hartig,
Özsu and Daudjee, *Diversified Stress Testing of RDF Data Management
Systems*, ISWC 2014). Keep the repository query constants unchanged. Some
produce empty results at these scales. The seed-specific row counts in
`bench/watdiv/expected-rows.tsv` apply only to the small repository fixture.

```sh
assets=https://media.githubusercontent.com/media/comunica/comunica-performance-assets/master
for scale in 10 100; do
  curl -fsSL "$assets/watdiv-$scale.zip" -o "$work/watdiv-$scale.zip"
done
(cd "$work" && sha256sum -c - <<'SUMS'
3a9876a5d62e1f2bc0ab7b6f188e9ee66658a0b1d6600e82b03dd85453f35189  watdiv-10.zip
1731820db2a200f6d04e8c1c1bb42ac624fabde6a43d485bc1eeda5294651843  watdiv-100.zip
SUMS
)
export SPARQ_STORE_PROFILE=raw RAYON_NUM_THREADS=4
for scale in 10 100; do
  unzip -p "$work/watdiv-$scale.zip" dataset.nt > "$work/watdiv-$scale.nt"
  for suite in watdiv operators; do
    data="$work/$suite-$scale.nt"
    queries=bench/operators/queries
    if [ "$suite" = watdiv ]; then queries="$work/watdiv-q"; fi
    for profile in default compact; do
      "$work/$profile" memstat "$data" ntriples
      "$work/$profile" bench "$data" ntriples "$queries" 1 count
    done
  done
done
```

The commands show one pass. For each suite and scale, collect 15 interleaved
pairs, reversing the order between rounds. Run the default binary against
itself in the same rounds as a noise control.
Each invocation loads a fresh graph. Use `memstat`'s distinct triple count
for memory and the per-query time from `bench` for latency, excluding load.
Check for missing queries, `ERROR` rows and mismatched counts before comparing
times. Matching counts alone cannot establish binding equivalence, especially
for aggregates. The CLI profile test checks exact bindings for the join above.

Compare the median paired compact/default ratio for each query with its
default/default control. Resample whole pairs with replacement (10,000 draws,
seed 2821) for a percentile 95% confidence interval. Count a slowdown only
when its lower endpoint exceeds both unity and the control interval in
either direction (upper endpoint or reciprocal of the lower endpoint).
Apply the reciprocal rule to speedups. These are descriptive, per-query
comparisons on a shared host. They carry no correction for multiple testing.
