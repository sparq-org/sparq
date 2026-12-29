#!/usr/bin/env python3
# Verdict of one shard of the nightly Miri lane (.github/workflows/miri.yml).
#
# nextest exits with the same code for a test that Miri rejected and for a test that hit the
# per-test cap ([profile.default-miri] in .config/nextest.toml). This script reads nextest's
# `libtest-json-plus` event stream and names both classes in the step summary and as
# annotations:
#   * FAILURE: undefined behaviour, or a failed assertion.
#   * TIMEOUT: the test was terminated, so it gave no verdict. Its input is too large for the
#     interpreter; scale it with `miri_or` (crates/sparq-core/src/lib.rs).
# Both fail the shard. A stream with no test outcome fails it too: nextest did not run.
#
# Usage: scripts/miri_classify_verdict.py --shard <k>/<N> --events FILE   (default: stdin)
# Self-test: scripts/miri_classify_verdict.py --self-test

from __future__ import annotations

import argparse
import json
import os
import re
from pathlib import Path
import sys

TIMEOUT_REASON = "time limit exceeded"


def classify(lines: list[str]) -> tuple[list[str], list[str], int]:
    """-> (timed_out_names, failed_names, n_ok). A failure whose reason is the
    slow-timeout terminate is a TIMEOUT; anything else is a real FAILURE."""
    timed_out: list[str] = []
    failed: list[str] = []
    n_ok = 0
    for raw in lines:
        raw = raw.strip()
        if not raw.startswith("{"):
            continue
        try:
            e = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if e.get("type") != "test":
            continue
        event = e.get("event")
        name = e.get("name", "<unknown>")
        if event == "ok":
            n_ok += 1
        elif event in ("failed", "timeout"):
            reason = str(e.get("reason") or "")
            if event == "timeout" or reason == TIMEOUT_REASON:
                timed_out.append(name)
            else:
                failed.append(name)
    return timed_out, failed, n_ok


def _emit(shard: str, timed_out: list[str], failed: list[str], n_ok: int) -> int:
    summary_path = os.environ.get("GITHUB_STEP_SUMMARY")
    lines = [
        f"### 🤖 Miri UB verdict — shard {shard}",
        "",
        f"- ✅ passed: **{n_ok}**",
        f"- ⏱️ timed out (no verdict): **{len(timed_out)}**",
        f"- ❌ genuine failures (UB / assertion): **{len(failed)}**",
        "",
    ]
    if timed_out:
        lines.append("**Timed-out tests (scale the input with `miri_or`):**")
        lines += [f"- `{n}`" for n in timed_out]
    if failed:
        lines.append("**Genuine failures (investigate — a Miri UB lane failure is a real bug):**")
        lines += [f"- `{n}`" for n in failed]
    lines.append("")
    if failed:
        lines.append("**Verdict: ❌ FAIL** — a test failed under Miri. Investigate the UB/assertion.")
    elif timed_out:
        lines.append(
            "**Verdict: ❌ FAIL** — Miri found no fault in the completed tests, but the tests "
            "above were terminated at the per-test cap and gave no verdict."
        )
    else:
        lines.append("**Verdict: ✅ PASS** — all tests in this shard verified clean under Miri.")

    block = "\n".join(lines) + "\n"
    if summary_path:
        with open(summary_path, "a", encoding="utf-8") as fh:
            fh.write(block)
    else:
        sys.stdout.write(block)

    for n in failed:
        print(f"::error title=Miri UB failure (shard {shard})::{n} failed under Miri "
              f"(not a timeout) — a genuine undefined-behaviour / assertion finding.")
    for n in timed_out:
        print(f"::error title=Miri timeout (shard {shard})::{n} exceeded the per-test "
              f"cap and gave no verdict — scale its input with `miri_or`.")

    return 1 if failed or timed_out else 0


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description="Classify one Miri nextest shard's verdict.")
    p.add_argument("--shard", default="?", help="shard label for annotations/summary")
    p.add_argument("--events", help="read the JSON event stream from FILE instead of stdin")
    p.add_argument("--self-test", action="store_true")
    args = p.parse_args(argv)

    if args.self_test:
        return _self_test()

    if args.events:
        with open(args.events, encoding="utf-8") as fh:
            lines = fh.readlines()
    else:
        lines = sys.stdin.readlines()
    timed_out, failed, n_ok = classify(lines)
    # "Silence must not look like green": an event stream with NO test outcomes at all means
    # nextest never ran the tests (build break / miri sysroot failure / crash before emitting),
    # NOT a clean shard. Treat it as FATAL so a setup failure cannot masquerade as a pass.
    if not timed_out and not failed and n_ok == 0:
        print(f"::error title=Miri shard produced no test outcomes (shard {args.shard})::"
              "the libtest-json-plus stream carried no ok/failed/timeout events — nextest likely "
              "failed to build/run the shard (see the .stderr above). Failing the shard: an empty "
              "verdict is NOT a clean pass.")
        summary = os.environ.get("GITHUB_STEP_SUMMARY")
        msg = (f"### 🤖 Miri UB verdict — shard {args.shard}\n\n"
               "**Verdict: ❌ FAIL** — no test outcomes in the event stream (build/run failure, "
               "not a clean pass). See the step log's `.stderr` dump.\n")
        if summary:
            with open(summary, "a", encoding="utf-8") as fh:
                fh.write(msg)
        else:
            sys.stdout.write(msg)
        return 1
    return _emit(args.shard, timed_out, failed, n_ok)


# --------------------------------------------------------------------------- #
_FIX = [
    json.dumps({"type": "test", "event": "ok", "name": "a::light_ok"}),
    json.dumps({"type": "test", "event": "ok", "name": "a::another_ok"}),
    # a slow-timeout termination — nextest reports it as failed w/ this reason
    json.dumps({"type": "test", "event": "failed", "name": "a::heavy_loader",
                "reason": "time limit exceeded", "exec_time": 6000.0}),
]
_FIX_REAL = _FIX + [
    json.dumps({"type": "test", "event": "failed", "name": "a::aliasing_ub",
                "stdout": "error: Undefined Behavior: ..."}),
]


def _self_test() -> int:
    fails = []

    def ck(cond, label):
        if not cond:
            fails.append(label)

    # 1. timeouts only => classified as timeouts, no real failures.
    t, f, ok = classify(_FIX)
    ck(t == ["a::heavy_loader"], "heavy loader is a timeout")
    ck(f == [], "no real failures on timeout-only")
    ck(ok == 2, "two ok tests counted")
    ck(_emit("X", t, f, ok) == 1, "timeout-only shard is fatal (no verdict)")

    # 2. a genuine UB failure => real failure => fatal.
    t, f, ok = classify(_FIX_REAL)
    ck(t == ["a::heavy_loader"], "timeout still classified as timeout")
    ck(f == ["a::aliasing_ub"], "UB is a genuine failure")
    ck(_emit("X", t, f, ok) == 1, "a real UB failure exits 1 (fatal)")

    # 3. all-pass => exit 0.
    t, f, ok = classify([json.dumps({"type": "test", "event": "ok", "name": "a::x"})])
    ck((t, f, ok) == ([], [], 1), "all-pass classification")
    ck(_emit("X", t, f, ok) == 0, "all-pass exits 0")

    # 4. a nextest `event:timeout` (older schema) also counts as a timeout, not a failure.
    t, f, ok = classify([json.dumps({"type": "test", "event": "timeout", "name": "a::t"})])
    ck(t == ["a::t"] and f == [], "event:timeout treated as timeout")

    # 5. non-test / malformed lines ignored, don't crash.
    t, f, ok = classify(["not json", json.dumps({"type": "suite", "event": "started"}), ""])
    ck((t, f, ok) == ([], [], 0), "non-test lines ignored")

    # 6. empty / no-test-outcome stream via main() => FATAL (silence != green).
    import tempfile
    with tempfile.TemporaryDirectory() as td:
        empty = os.path.join(td, "empty.jsonl")
        with open(empty, "w", encoding="utf-8") as fh:
            fh.write(json.dumps({"type": "suite", "event": "started"}) + "\n")
        ck(main(["--shard", "Z", "--events", empty]) == 1,
           "no test outcomes => fatal exit 1")
        # a stream WITH a passing test via main() => exit 0.
        good = os.path.join(td, "good.jsonl")
        with open(good, "w", encoding="utf-8") as fh:
            fh.write(json.dumps({"type": "test", "event": "ok", "name": "a::x"}) + "\n")
        ck(main(["--shard", "Z", "--events", good]) == 0, "a real pass via main => exit 0")

    # 7. The workflow must use one shard count everywhere: matrix, labels, partition, verdict.
    workflow = (Path(__file__).resolve().parents[1] / ".github/workflows/miri.yml").read_text(
        encoding="utf-8"
    )
    totals = re.findall(r"\$\{\{ matrix\.shard \}\}/(\d+)", workflow)
    ck(len(totals) == 4 and len(set(totals)) == 1,
       f"workflow labels, partitions, and classifies one shard count, got {totals}")
    shards = ", ".join(str(k) for k in range(1, int(totals[0]) + 1)) if totals else "?"
    ck(f"shard: [{shards}]" in workflow, "workflow matrix enumerates every shard")

    if fails:
        for x in fails:
            print(f"::error::miri_classify_verdict self-test FAILED: {x}")
        return 1
    print("miri_classify_verdict self-test: timeout/real-failure classification + exits OK.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
