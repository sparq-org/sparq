# Resource paper HTTP comparison

Run from the pinned checkout as root on the dedicated Ubuntu VM with Rust,
Python, a JDK, Docker, curl, GNU build tools and Boost date-time installed.
Set `HOST_LABEL` to the actual machine description or use its hostname.

```sh
HOST_LABEL="$(hostname)" bash scripts/bench/resource-paper-gather-instance.sh
python3 scripts/bench/resource_paper_summary.py
```

The gather runs sparq-server, Oxigraph read-only, Fuseki over an offline-loaded
TDB2 store, Virtuoso and QLever serially. It includes the heavy SP2Bench queries
and all WatDiv Basic-Testing templates. The official generator draws seeded
parameters against the generated corpus. Empty results stay in the workload.

The driver uses persistent loopback HTTP, excludes warm-ups from statistics,
and checks reference counts, ASK values and result multiset hashes. Missing
engine prerequisites produce skipped envelopes. Watch `/root/GATHER_STEP`
for progress and `/root/GATHER_DONE` for completion.

Find the per-engine JSON with query texts and raw trials, `summary.md` and
`trials.csv` in `bench/competitor-results/resource-paper/`. The summariser
rebuilds the CSV and prints Markdown. Use a separate `RESULTS_DIR` for each
gather and pass it as the summariser’s directory argument. For local checks,
override `SP2B_TRIPLES`, `WATDIV_SF`, `WATDIV_INSTANCES`, space-separated
`ENGINES` and `GATHER_DIR` (the marker directory).
