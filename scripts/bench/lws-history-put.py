"""Compare versioned PUTs on equally populated embedded indexes.

Build crates/sparq-lws-core/examples/history_put.rs unchanged on both revisions
(copy just the example into the baseline tree). From each tree run
    cargo build --release -p sparq-lws-core --example history_put
Keep the two release/examples/history_put executables separately, then run
    python3 scripts/bench/lws-history-put.py BEFORE AFTER > history.json
The timer covers CompositeStore::write including the index commit. Pod setup,
interprocess communication and verification of live and retained bytes are untimed.
"""

import argparse
import hashlib
import json
import random
import subprocess
from contextlib import ExitStack
from pathlib import Path
from statistics import median


def summarize(pairs):
    """Bootstrap complete pairs to keep observations from the same round together."""
    rng = random.Random(7254)
    deltas = [right - left for left, right in pairs]
    samples = sorted(median(rng.choices(deltas, k=len(deltas))) for _ in range(10000))
    return {
        "pairs_ns": pairs,
        "median_right_minus_left_ns": median(deltas),
        "bootstrap_95pct_ns": [samples[249], samples[9749]],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--resources", type=int, default=256)
    parser.add_argument("--retained", type=int, default=3)
    parser.add_argument("--pairs", type=int, default=40)
    args = parser.parse_args()
    warmup = 4
    if args.retained < 1 or args.pairs < 2 or args.resources < args.pairs + warmup:
        parser.error(
            "need retained >= 1, pairs >= 2 and one resource per pair and warmup"
        )

    with ExitStack() as stack:

        def worker(binary):
            process = stack.enter_context(
                subprocess.Popen(
                    [binary.resolve(), str(args.resources), str(args.retained)],
                    stdin=subprocess.PIPE,
                    stdout=subprocess.PIPE,
                    text=True,
                )
            )
            if process.stdout.readline().strip() != "ready":
                raise RuntimeError(f"{binary} failed to seed the pod")
            return process

        arms = {
            "before_after": (worker(args.before), worker(args.after)),
            "before_before": (worker(args.before), worker(args.before)),
        }
        pairs = {key: [] for key in arms}
        for i in range(warmup + args.pairs):
            for key, workers in arms.items():
                # Alternate AB and BA. Each pair overwrites a fresh resource.
                times = []
                for process in workers[::-1] if i % 2 else workers:
                    print(i, file=process.stdin, flush=True)
                    times.append(int(process.stdout.readline()))
                if i >= warmup:
                    pairs[key].append(times[::-1] if i % 2 else times)
    if any(p.returncode for workers in arms.values() for p in workers):
        raise RuntimeError("benchmark worker failed")
    print(
        json.dumps(
            {
                "resources": args.resources,
                "retained_per_resource": args.retained,
                "warmup_pairs": warmup,
                "binary_sha256": {
                    name: hashlib.sha256(path.read_bytes()).hexdigest()
                    for name, path in (("before", args.before), ("after", args.after))
                },
                **{key: summarize(rows) for key, rows in pairs.items()},
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    main()
