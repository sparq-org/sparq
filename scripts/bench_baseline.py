#!/usr/bin/env python3
"""Run each requested suite first on the last published commit, then on the warm current build."""

from __future__ import annotations

import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile


def suite_for(name: str) -> str:
    # Most metrics carry the suite prefix. Synthetic queries have no prefix.
    if re.match(r"q[0-9]+_", name):
        return "synthetic"
    if name.startswith("zk_trace_"):
        return "zk-trace"
    if name == "snikmeta_decode_s":
        return "hdt"
    suite = name.partition("_")[0]
    if not re.fullmatch(r"[a-z0-9]+", suite):
        raise ValueError("invalid timing metric prefix")
    return suite


def compare(scale: str, commit: str, metrics: list[str]) -> dict:
    root = Path(__file__).resolve().parents[1]
    suites = sorted({suite_for(name) for name in metrics})
    results = {"baseline": [], "current": []}
    with tempfile.TemporaryDirectory(prefix="bench-baseline-") as tmp:
        base = Path(tmp) / "base"
        # Keep the shallow fetch, index, lockfile churn and target trees out of the publisher.
        origin = subprocess.check_output(["git", "remote", "get-url", "origin"], cwd=root,
                                         text=True).strip()
        subprocess.run(["git", "init", "-q", base], check=True)
        subprocess.run(["git", "fetch", "-q", "--depth=1", "--no-tags", origin, commit],
                       cwd=base, check=True)
        subprocess.run(["git", "checkout", "-q", "--detach", commit], cwd=base, check=True)
        driver = root / "scripts/ci-bench.sh"
        isolated = os.environ.copy()
        isolated.pop("CARGO_BUILD_BUILD_DIR", None)
        for suite in suites:
            # The two standalone projects harvest Criterion from their own target directories.
            project = base / "bench" / suite if suite in ("zk", "zk-trace") else base
            isolated["CARGO_TARGET_DIR"] = str(project / "target")
            for side, tree in (("baseline", base), ("current", root)):
                output = Path(tmp) / f"{side}-{suite}.json"
                cmd = ["bash", driver, "--suite", suite, scale, output]
                print(f"Running {side} {suite}", file=sys.stderr)
                subprocess.run(cmd, cwd=tree, env=isolated if tree == base else None,
                               stdout=sys.stderr, check=True)
                rows = json.loads(output.read_text(encoding="utf-8"))
                if not isinstance(rows, list):
                    raise ValueError(f"invalid {side} results for {suite}")
                results[side].extend(rows)
    return results


def main(args: list[str]) -> int:
    if len(args) < 3 or not args[0].isdecimal() or not re.fullmatch("[0-9a-f]{40}", args[1]):
        print("expected scale, published commit id and timing metric names")
        return 1
    try:
        results = compare(args[0], args[1], args[2:])
    except subprocess.CalledProcessError as exc:
        # Do not echo the remote URL or any command credentials into the report.
        if exc.cmd[0] == "git":
            print(f"baseline git {exc.cmd[1]} failed")
        else:
            stage = "build" if exc.returncode == 101 else "benchmark"
            print(f"{Path(exc.cmd[-1]).stem} {stage} failed (exit {exc.returncode})")
        return 1
    except (OSError, ValueError) as exc:
        print(f"could not prepare or read comparison: {exc}")
        return 1
    print(json.dumps(results))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
