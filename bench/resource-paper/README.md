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

The driver uses persistent loopback HTTP, excludes warm-ups from latency statistics,
and checks reference counts, ASK values and result multiset hashes. Missing
engine prerequisites produce skipped envelopes. Watch `/root/GATHER_STEP`
for progress and `/root/GATHER_DONE` for completion.

Find the per-engine JSON with query texts and raw trials, `summary.md` and
`trials.csv` in `bench/competitor-results/resource-paper/`. The summariser
rebuilds the CSV and prints Markdown. Use a separate `RESULTS_DIR` for each
gather and pass it as the summariser’s directory argument. For local checks,
override `SP2B_TRIPLES`, `WATDIV_SF`, `WATDIV_INSTANCES`, space-separated
`ENGINES` and `GATHER_DIR` (the marker directory).

Each engine gets a memory limit of 75% of `MemTotal` by default. Set
`RESOURCE_PAPER_MEMORY_MAX` to a positive byte count or an integer with a
binary `K`, `M` or `G` suffix to override it. The limit covers loading and
serving with swap disabled. Native recipes run in a separate systemd scope
when running as root with systemd and `systemd-run` available. Otherwise
they run uncapped. Check `config.memory_limit` and `config.memory_max_bytes`
(null when uncapped) in each envelope. The gather passes the limit to the
Docker recipes via `SAME_BOX_MEMORY_MAX`, which defaults to unset outside the gather.

If a server dies, the gather marks the trial `crashed` and the rest of that
instance `crashed-not-run`. The `oom` flag records evidence of an out-of-memory
kill. The gather reloads the store for the next instance and records each
reload in `restart_loads`, preserving the initial `load`. If the server dies
again after three restarts in one suite, the gather marks the remaining
instances `skipped-after-crashes` and moves on to the next engine.
