# Inference benchmarks

## N3 competitor columns — `eye-comparison.sh` (EYE / cwm / jen3)

`bench/inference/eye-comparison.sh` compares sparq's N3 forward closure against **EYE**
(required on `PATH` or set `EYE` to its executable) and two optional
columns added by sq-hmd7l.11: **cwm** (W3C SWAP, Python 2; [`get-cwm.sh`](./get-cwm.sh)
installs the pinned source) and **jen3** (`java -jar jen3.jar`, a Java/Apache-Jena fork
with N3 support — *not* an npm library). An absent optional tool prints `absent` in its
column and the run stays green (graceful skip). Knobs: `CWM=`, `JEN3_JAR=`, `JAVA=`,
plus heavy-cell opt-ins `CWM_HEAVY=1` and `EYE_DT100K=1` / `JEN3_DT100K=1` /
`CWM_DT100K=1`.

The runner checks sparq's closure size before timing. It counts rule-free
output for cwm and adds jen3's derived count to the input facts. A mismatch
fails the run. EYE is timed only. Its historical counts are in
[`eye-comparison.md`](./eye-comparison.md). The runner checks for the executable
but does not enforce its version.

sparq takes the minimum of three runs. Peers use three runs for `socrates`
and `dt1k` and one for other enabled workloads.
Set `SPARQ_INFER_JSON` to write the table as JSON. Leave heavy-cell variables
unset to skip those runs. Any nonempty value enables them.

## DeepTaxonomy (DT) — the rule-heavy stress test
`gen_deeptaxonomy.py N` writes one instance fact, an N-deep `:sc` chain and
one rule that propagates the instance type up the chain.
The instance must be re-typed up the whole chain; NAIVE forward chaining re-derives the entire
closure every round (O(N²)), while semi-naive (delta-driven) + fact indexing + delta-first
join ordering is LINEAR.

The generator writes N3 to stdout. `eye-comparison.sh` times sparq's forward
closure at 1k, 10k and 100k levels. For the closure and query checks, see
[`bench/deep-taxonomy`](../deep-taxonomy/README.md).

Reference (RR-2023 paper, i7-1165G7 laptop) for DT-1000: EYE-fw 0.1 s, VLog 1.6 s, Nemo 1.7 s,
cwm 180 s — sparq is faster than EYE-fw and substantially faster than VLog/Nemo on DT-1000
(different hardware; indicative). These are CITED external figures; see
research/inference-sota.md for the full landscape. The paper's DT-1000 has 3,001 rules, one per
subclass link. `gen_deeptaxonomy.py` has one rule and writes the links as facts, which is far less
work for cwm: here it is faster than EYE on dt1k.

## RDFS/OWL materialization (semi-naive + index)
`owl-bench.sh` runs the instance hierarchy under both RDFS and OWL. The other
OWL workloads exercise a transitive property chain and restrictions. It reports
the minimum of three CLI timings. Set `OWL_BENCH_JSON` to save the rows as JSON.
Both runners accept `SPARQ_CLI` (default `target/release/sparq-cli`).
