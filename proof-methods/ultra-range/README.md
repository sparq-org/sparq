# UltraHonk byte packing experiment

Research grade and externally unaudited. This standalone experiment takes a
public word and three private bytes per tuple. The relation checks the packing
equation and the range of each byte. The negative witness preserves the word
and violates a byte bound. The direct builder uses the same UltraZK flavour
and default IO as the pinned CLI. It compares the dyadic helper with a small
range tag on a wire already present in the arithmetic trace.

Use a dedicated checkout of `aztec-packages` at tag
`v5.0.0-nightly.20260324`, its Linux CMake build prerequisites, clang++,
Python with msgpack, the query tool pins and a populated
`/tmp/sparq_noir_query_crs`. Export the workspace's `CARGO_TARGET_DIR`.
From the repository root, set `AZTEC` to that checkout and `OUT` to a fresh
experiment directory outside the repository.

```sh
mkdir -p "$OUT"
bash proof-methods/ultra-range/build.sh "$AZTEC"
python3 -B proof-methods/ultra-range/probe.py > "$OUT/opcodes.jsonl"
python3 -B proof-methods/ultra-range/compare.py "$AZTEC/barretenberg/cpp/build/packing" "$OUT"
```

The probe measures finalized gate counts with isolated operands and a common
public anchor. The comparison writes `packing.jsonl` and `packing.json`.
The C++ prove timer covers proof construction after instance and key setup.
The CLI prove timer includes process startup and key generation. Compare the
two C++ variants for proof construction, and use the independent CLI check
for verification across all variants. No query backend uses this experiment.
