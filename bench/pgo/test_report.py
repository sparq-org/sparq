#!/usr/bin/env python3
# [FABLE-5] sq-98w7z.4 — hermetic tests for report.py's hard correctness differential.
#
# The differential must reject result-set SHAPE drift, not just row-count drift on
# the intersection: a truncated variant TSV, a missing suite, or extra variant
# queries must all exit nonzero and leave NO gate-usable summary.json behind
# (bolt.sh gates BOLT on summary.json's pgo geomean).
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPORT = HERE / "report.py"

BASELINE_TSV = "q1\t10\t100.0\nq2\t20\t200.0\nq3\t30\t300.0\n"


def make_results(variant_tsvs):
    # One results dir: baseline + one 'pgo' variant, watdiv suite only (a suite
    # absent from BOTH sides is legitimately skipped).
    root = Path(tempfile.mkdtemp(prefix="pgo-report-test-"))
    (root / "baseline").mkdir()
    (root / "baseline" / "watdiv.tsv").write_text(BASELINE_TSV)
    (root / "pgo").mkdir()
    for name, body in variant_tsvs.items():
        (root / "pgo" / name).write_text(body)
    return root


def run_report(root):
    return subprocess.run(
        [sys.executable, str(REPORT), str(root), "baseline", "pgo"],
        capture_output=True,
        text=True,
    )


def check(label, root, expect_rc_zero, expect_summary):
    proc = run_report(root)
    ok_rc = (proc.returncode == 0) == expect_rc_zero
    ok_summary = (root / "summary.json").is_file() == expect_summary
    if ok_rc and ok_summary:
        print(f"ok: {label}")
        return 0
    print(f"FAIL: {label}: rc={proc.returncode} summary={ (root / 'summary.json').is_file() }", file=sys.stderr)
    print(proc.stderr, file=sys.stderr)
    return 1


def test_measurement_files():
    failures = 0
    with tempfile.TemporaryDirectory(prefix="pgo test ") as tmp:
        root = Path(tmp)
        here = root / "bench/pgo"
        here.mkdir(parents=True)
        (here / "run.sh").write_text((HERE / "run.sh").read_text())
        for suite in ("watdiv", "sp2b", "bsbm"):
            folder = root / "bench" / suite
            folder.mkdir()
            (folder / "gen.sh").write_text('echo "$0"\n')
        for name, body in (("rustc", "echo 'host: test'"),
                           ("sparq-cli", "printf 'q1\\t1\\t10\\n'")):
            path = root / name
            path.write_text("#!/bin/sh\n" + body + "\n")
            path.chmod(0o700)

        env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"], PGO_SCRATCH=tmp,
                   PGO_SKIP_SERVE="1", PGO_MIN_FREE_GB="0", INGEST_ITERS="1")
        results = root / "results"
        for label, iters in (("baseline", "1"), ("pgo", "2")):
            dest = results / label
            dest.mkdir(parents=True)
            (dest / "serve.json").write_text("{}")
            (results / "summary.json").write_text("{}")
            subprocess.run(["bash", here / "run.sh", "measure-variant", label, tmp],
                           env=dict(env, ITERS=iters), check=True, capture_output=True)
            if (dest / "serve.json").exists() or (results / "summary.json").exists():
                print("FAIL: stale serve or summary", label)
                failures += 1
            (dest / "serve.json").unlink(missing_ok=True)
            (dest / "ingest.txt").write_text("1")
        failures += check("different iteration settings", results, False, False)
        subprocess.run(["bash", here / "run.sh", "measure-variant", "pgo", tmp],
                       env=dict(env, ITERS="1"), check=True, capture_output=True)
        (results / "pgo/ingest.txt").write_text("1")
        failures += check("matching iteration settings", results, True, True)
        (results / "pgo/incomplete").touch()
        failures += check("interrupted rerun", results, False, False)
        (results / "summary.json").write_text("{}")
        (root / "sparq-cli").write_text("#!/bin/sh\nexit 1\n")
        failed = subprocess.run(["bash", here / "run.sh", "measure-variant", "pgo", tmp],
                                env=dict(env, ITERS="1"), capture_output=True)
        if not failed.returncode or (results / "summary.json").exists():
            print("FAIL: failed measurement left a summary")
            failures += 1
    return failures


def main():
    failures = 0

    # Identical shape + rows -> passes and writes the gate summary.
    root = make_results({"watdiv.tsv": "q1\t10\t90.0\nq2\t20\t180.0\nq3\t30\t270.0\n"})
    failures += check("identical shape passes", root, expect_rc_zero=True, expect_summary=True)
    if (root / "summary.json").is_file():
        summary = json.loads((root / "summary.json").read_text())
        if "query_geomean_pct" not in summary["variants"].get("pgo", {}):
            print("FAIL: passing run must record the pgo query geomean", file=sys.stderr)
            failures += 1

    root = make_results({"watdiv.tsv": "a\t1\t1\nb\t2\t1\n"})
    (root / "baseline/watdiv.tsv").write_text("a\t1\t1\nb\t2\t4\n")
    proc = run_report(root)
    summary = json.loads((root / "summary.json").read_text())
    if summary["variants"]["pgo"]["query_geomean_pct"] != 100:
        print("FAIL: geometric mean of ratios")
        failures += 1

    # Truncated variant TSV (missing query) -> nonzero, no summary.
    root = make_results({"watdiv.tsv": "q1\t10\t90.0\nq2\t20\t180.0\n"})
    failures += check("truncated variant fails", root, expect_rc_zero=False, expect_summary=False)

    # Extra variant query -> nonzero, no summary.
    root = make_results({"watdiv.tsv": BASELINE_TSV + "q4\t40\t400.0\n"})
    failures += check("extra variant query fails", root, expect_rc_zero=False, expect_summary=False)

    # Wholly missing variant suite -> nonzero, no summary — even with a STALE
    # summary.json from a previous good run lying around.
    root = make_results({})
    (root / "summary.json").write_text('{"variants": {"pgo": {"query_geomean_pct": 99.0}}}\n')
    failures += check("missing variant suite fails + drops stale summary", root, expect_rc_zero=False, expect_summary=False)

    # Row-count drift on an identical shape -> nonzero, no summary.
    root = make_results({"watdiv.tsv": "q1\t10\t90.0\nq2\t21\t180.0\nq3\t30\t270.0\n"})
    failures += check("row-count mismatch fails", root, expect_rc_zero=False, expect_summary=False)

    if "stage is unlocked" in run_report(root).stdout:
        print("FAIL: unlocked despite incorrect answers")
        failures += 1

    for bad in ("q4\tERROR\tbad\tquery\n", "q1\t10\t100\n", "q4\tbad\n",
                "q4\tERROR\tbad\n", "q4\t1\tNaN\n", "q4\t1\tinf\n", "q4\t1\t0\n"):
        root = make_results({"watdiv.tsv": BASELINE_TSV + bad})
        (root / "baseline/watdiv.tsv").write_text(BASELINE_TSV + bad)
        (root / "summary.json").write_text("{}")
        failures += check("invalid row " + repr(bad), root, False, False)

    root = make_results({"watdiv.tsv": BASELINE_TSV})
    proc = subprocess.run([sys.executable, REPORT, root, "baseline"], capture_output=True)
    if proc.returncode == 0:
        print("FAIL: no comparison variant")
        failures += 1

    root = make_results({})
    (root / "baseline/watdiv.tsv").unlink()
    failures += check("no query data", root, False, False)
    root = make_results({"watdiv.tsv": BASELINE_TSV, "ingest.txt": "nan"})
    failures += check("invalid ingest", root, False, False)

    serve = dict(queries=2, passes=2, requests=4, wall_s=1, rps=4, p50_ms=1, p99_ms=2, total_bytes=8)
    for changes in ({}, {"total_bytes": 7}, {"queries": 1, "passes": 4}, {"requests": 3},
                    {"rps": 0}, {"p99_ms": float("nan")}):
        root = make_results({"watdiv.tsv": BASELINE_TSV, "serve.json": json.dumps(dict(serve, **changes))})
        (root / "baseline/serve.json").write_text(json.dumps(serve))
        failures += check("serve " + str(changes), root, not changes, not changes)

    for time, unlock in ((10299.6, False), (10300, True)):
        root = make_results({"watdiv.tsv": "q1\t1\t10000\n"})
        (root / "baseline/watdiv.tsv").write_text("q1\t1\t%s\n" % time)
        proc = run_report(root)
        summary = json.loads((root / "summary.json").read_text())
        gm = summary["variants"]["pgo"]["query_geomean_pct"]
        if (gm >= 3) != unlock or ("stage is unlocked" in proc.stdout) != unlock:
            print("FAIL: BOLT gate before rounding", time)
            failures += 1

    failures += test_measurement_files()
    with tempfile.TemporaryDirectory() as tmp:
        Path(tmp, "q.rq").write_text("SELECT * WHERE {}")
        for mode, flag in (("train", "--repeat"), ("measure", "--batches")):
            proc = subprocess.run([sys.executable, HERE / "serve_driver.py", "--mode", mode,
                                   "--queries-dir", tmp, "--port", "0", flag, "0"], capture_output=True)
            if proc.returncode != 2:
                print("FAIL: empty", mode)
                failures += 1

    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
