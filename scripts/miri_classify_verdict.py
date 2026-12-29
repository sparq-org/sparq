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
# Both fail the shard. So does a run that nextest did not finish: a stream with no test outcome, a
# test or suite that started and did not end, or an exit code that the outcomes do not explain.
#
# Usage: scripts/miri_classify_verdict.py --shard <k>/<N> --events FILE --exit-code N
# Self-test: scripts/miri_classify_verdict.py --self-test

from __future__ import annotations

import argparse
import json
import os
import re
from pathlib import Path
import sys

TIMEOUT_REASON = "time limit exceeded"
TESTS_FAILED = 100  # nextest's exit code when tests ran and at least one did not pass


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


def cut_off(lines: list[str], exit_code: int, passed: bool) -> str:
    """Why this run gives no verdict on every test, or "" when nextest finished it."""
    running: dict[tuple[str, str], int] = {}
    for raw in lines:
        if not raw.strip():
            continue
        try:
            e = json.loads(raw)
            kind, event = e["type"], e["event"]
        except (ValueError, TypeError, KeyError):
            return f"the event stream holds a line that is no event: {raw.strip()[:80]!r}"
        if kind not in ("suite", "test"):
            continue
        # A suite event has no name, and one suite can start before another ends.
        key = (kind, e.get("name", "") if kind == "test" else "")
        running[key] = running.get(key, 0) + (1 if event == "started" else -1)
    left = [name or kind for (kind, name), n in running.items() if n > 0]
    if left:
        return "started and did not end: " + ", ".join(sorted(left))
    if exit_code != (0 if passed else TESTS_FAILED):
        return f"nextest exited with {exit_code}, which the test outcomes do not explain"
    return ""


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
    p.add_argument("--exit-code", type=int, help="nextest's exit code")
    p.add_argument("--self-test", action="store_true")
    args = p.parse_args(argv)

    if args.self_test:
        return _self_test()

    if args.exit_code is None:
        p.error("--exit-code is required")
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
    verdict = _emit(args.shard, timed_out, failed, n_ok)
    if reason := cut_off(lines, args.exit_code, passed=verdict == 0):
        print(f"::error title=Miri shard was cut off (shard {args.shard})::{reason}. "
              "A test without an end gave no verdict, whatever the summary counts.")
        return 1
    return verdict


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

    # 6. whole runs through main(): only one that nextest finished cleanly passes.
    import tempfile
    suite = [json.dumps({"type": "suite", "event": e}) for e in ("started", "ok", "failed")]

    def test(event, **more):
        return json.dumps({"type": "test", "event": event, "name": "a::x", **more})

    skipped = [test(e, name="a::skipped") for e in ("started", "ignored")]  # as nextest reports it
    whole = [suite[0], *skipped, test("started"), test("ok"), suite[1]]
    red = [suite[0], test("started"), test("failed", stdout="UB"), suite[2]]
    with tempfile.TemporaryDirectory() as td:
        for label, lines, code, want in [
            ("a finished run", whole, 0, 0),
            ("no test outcome", [suite[0]], 0, 1),
            ("a failed test", red, 100, 1),
            ("a test that did not end", whole[:-1] + [test("started", name="a::y")] + whole[-1:], 0, 1),
            ("a suite that did not end", whole[:-1], 0, 1),
            ("a killed nextest", whole, 137, 1),
            ("a failure that the stream does not hold", whole, 100, 1),
            ("a line cut in half", whole + [suite[1][:9]], 0, 1),
        ]:
            path = os.path.join(td, "events.jsonl")
            Path(path).write_text("\n".join(lines) + "\n", encoding="utf-8")
            ck(main(["--shard", "Z", "--events", path, "--exit-code", str(code)]) == want, label)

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
