# sparq vs QLever — Olympics benchmark

A reproducible comparison of sparq against [QLever](https://github.com/ad-freiburg/qlever)
on the standard **Olympics** dataset (120 years of Olympics, ~1.78M triples).

Only the harness is tracked; the data (~323 MB) and QLever index are generated.

## Run

```sh
# From the repository root, with native QLever binaries, curl and unzip on PATH.
cargo build -p sparq-cli --release
cd bench/qlever-olympics
python3 -m venv ../../.qlever-venv && ../../.qlever-venv/bin/pip install qlever
# Use the tracked Qleverfile.
../../.qlever-venv/bin/qlever get-data                # downloads olympics.nt
../../.qlever-venv/bin/qlever index                   # builds the native index
../../.qlever-venv/bin/qlever start                   # serves on :7019

# compare:  compare.py <iters> <pass>     pass = endtoend | compute
../../.qlever-venv/bin/python compare.py 5 endtoend   # fair end-to-end
../../.qlever-venv/bin/python compare.py 5 compute    # fair compute-only
```

## What it measures

- `queries/` — 10 SELECT queries (scan, star joins, chains, filter, aggregation,
  OPTIONAL). The **end-to-end** pass (`endtoend`): both engines compute *and
  serialise the full result to SPARQL JSON*. Result sizes are the correctness
  cross-check.
- `queries-count/` — 8 of those patterns wrapped in `SELECT (COUNT(*) ...)` (the
  BGP/scan/filter/OPTIONAL ones; not `q01`/`q09`, which are already aggregates).
  The **compute** pass: sparq runs `queries/` in `count` mode (solution count, no
  term materialisation) and QLever runs the COUNT-wrapped query; their counts are
  compared (real correctness) and the time is join/scan compute with negligible
  serialisation.

Timing is min-of-N. The script requests a QLever cache clear before each run
and ignores clear failures. The Docker label in its output is fixed. QLever's
time comes from `query-time-ms`. The script uses zero if the field is missing.
Sparq's time is in-process. Both columns marked `m` are in milliseconds.
The harness fails hard if sparq-cli errors or a query result disagrees.

See `research/BENCHMARKS.md` for results and the (important) caveats: the first run used QLever
in Docker on macOS and the dataset fits in RAM — both favour sparq — yet
**QLever's engine is ~3× faster on compute**, in that first run. See `bench/qlever-baselines.md` for native results.
