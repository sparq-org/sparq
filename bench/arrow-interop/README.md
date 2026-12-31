# Arrow result interop panel

This non-featured panel compares `sparq-arrow`'s real `to_record_batch` export path
with pyoxigraph solution serialization over two pinned SELECT workloads. Exact RDF
solution **multisets are checked before the stopwatch is created**. A mismatch emits
no timing envelope. The panel omits the pyoxigraph column if unavailable.
The separate test requires pyoxigraph and runs the example through Cargo.

```sh
python3 bench/arrow-interop/test_arrow_interop.py
cargo build -p sparq-arrow --features arrow --example arrow_interop --release
python3 bench/arrow-interop/arrow_interop.py \
  --sparq-bin target/release/examples/arrow_interop --json-out /tmp/arrow-interop.json
```

The panel reports the minimum of `--iterations` runs (default 5), including
fixture loading on each call. Each sparq run starts a subprocess, even with
`--sparq-bin`. The pyoxigraph column runs in the Python process. The timings
include different overheads.
