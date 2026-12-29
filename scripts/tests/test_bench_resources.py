"""Exercise the CI emitter and gates with small, local instrument fixtures."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
RATCHETS = ("disk_index_bytes_per_triple", "comp_disk_index_bytes_per_triple", "op_allocs_total")
TRENDS = {"load_peak_rss_bytes", "build_peak_rss_bytes", "cli_binary_bytes", "op_peak_heap_bytes"}
for query in (ROOT / "bench/operators/queries").glob("*.rq"):
    TRENDS.update((f"op_{query.stem}_allocs", f"op_{query.stem}_peak_heap_bytes"))

REPORT = """op\tallocs\tpeak_bytes\trows\tstatus
q01_bgp\t13\t220\t7\tok
q02_star3\t17\t110\t3\tok
"""


class ResourceCollector(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.repo = Path(tmp.name)
        self.out = self.repo / "out.json"
        for name in ("scripts/ci-bench.sh", "scripts/lib/bench-resources.sh",
                     "scripts/lib/bench_allocations.py"):
            dest = self.repo / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, dest)
        queries = self.repo / "bench/operators/queries"
        queries.mkdir(parents=True)
        for name in ("q01_bgp", "q02_star3"):
            (queries / (name + ".rq")).touch()
        fixture = self.repo / "bench/alloc-track/expected-rows.tsv"
        fixture.parent.mkdir()
        fixture.write_text("# name\trows\nq01_bgp\t7\nq02_star3\t3\n")
        self.bin = self.repo / "build/release"
        self.bin.mkdir(parents=True)

        def stub(name, body):
            exe = self.bin / name
            exe.write_text("#!/usr/bin/env bash\nset -euo pipefail\n" + body)
            exe.chmod(0o755)

        stub("rustup", "exit 0")
        stub("cargo", """
echo "$*" >> cargo.log
case "$*" in
  'build --locked --release -q -p sparq-cli -p sparq-bench') ;;
  'run --locked --release -q --manifest-path bench/alloc-track/Cargo.toml --bin alloc_track -- --operators-only --scale 2000 --iters 3')
    cat report.tsv
    if [[ $FAULT == late ]]; then exit 1; fi ;;
  *) exit 2 ;;
esac
""")
        stub("sparq-bench", '[[ $1 == dump ]]; echo "$2" > "$3"')
        stub("sparq-cli", r"""
case "$1" in
  bench) echo 'loaded 5 triples in 0.01s (42 B/triple), dict (5 terms, 11 B/term)' >&2; exit 0 ;;
  reason) echo 'in 0.02s'; exit 0 ;;
esac
[[ $(cat "$2") == 200000 && $3 == ntriples && $RAYON_NUM_THREADS == 4 ]]
case "$1" in
  memstat)
    if [[ $FAULT != missing ]]; then printf 'triples\t5\n'; fi
    if [[ $FAULT == zero ]]; then printf 'vm_hwm_bytes\t0\n'
    else printf 'vm_hwm_bytes\t4096\n'; fi ;;
  save)
    mkdir -p "$4/nested"
    if [[ $FAULT == empty ]]; then exit 0; fi
    size=71
    if [[ $# == 5 ]]; then [[ $5 == compressed ]]; size=29; fi
    truncate -s "$size" "$4/index"
    printf abc > "$4/nested/dict" ;;
  build)
    [[ $SPARQ_DICT_SPILL == 1 && $SPARQ_DICT_SPILL_BUDGET_MB == 64 && $5 == 1 ]]
    mkdir "$4"
    echo built > "$4/index"
    if [[ $FAULT == build ]]; then exit 1; fi ;;
  *) exit 2 ;;
esac
""")

    def collect(self, *args, report=REPORT, fault="", fails=False):
        self.out.write_text("stale data")
        (self.repo / "report.tsv").write_text(report)
        env = {"PATH": f"{self.bin}:{os.environ['PATH']}", "CARGO_TARGET_DIR": str(self.bin.parent),
               "GITHUB_REF": "refs/heads/test", "FAULT": fault}
        result = subprocess.run(["bash", "scripts/ci-bench.sh", *args, self.out], cwd=self.repo,
                                env=env, capture_output=True, text=True)
        if fails:
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertFalse(self.out.exists(), "a failed run left publishable output")
            return result.stderr
        self.assertEqual(result.returncode, 0, result.stderr)
        rows = json.loads(self.out.read_text())
        values = {r["name"]: r["value"] for r in rows}
        self.assertEqual(len(rows), len(values))
        return values

    def test_fixed_corpus_and_aggregates_in_both_modes(self):
        det = self.collect("--deterministic-only", "17")
        full = self.collect("17")
        # Five distinct triples, including the nested dictionary in both totals.
        for result in (det, full):
            self.assertEqual(result["disk_index_bytes_per_triple"], 15)
            self.assertEqual(result["comp_disk_index_bytes_per_triple"], 6)
            self.assertEqual(result["op_allocs_total"], 30)
            self.assertTrue(all(type(result[k]) is int for k in RATCHETS))
        self.assertFalse(det.keys() & TRENDS)
        self.assertEqual(full["op_q01_bgp_allocs"], 13)
        self.assertEqual(full["op_q02_star3_allocs"], 17)
        self.assertEqual(full["op_q01_bgp_peak_heap_bytes"], 220)
        self.assertEqual(full["op_q02_star3_peak_heap_bytes"], 110)
        self.assertEqual(full["op_peak_heap_bytes"], 220)
        self.assertEqual(full["load_peak_rss_bytes"], 4096)
        self.assertGreater(full["build_peak_rss_bytes"], 0)
        self.assertEqual(full["cli_binary_bytes"], (self.bin / "sparq-cli").stat().st_size)

    def test_parse_retry_does_not_build_or_probe(self):
        self.assertEqual(set(self.collect("--parse-only")), {"parse_ns_per_byte"})
        self.assertFalse((self.repo / "cargo.log").exists())

    def test_changed_rows_fail_the_run(self):
        error = self.collect("--deterministic-only", "17", report=REPORT.replace("7\tok", "9\tok"),
                             fails=True)
        self.assertIn("q01_bgp: rows=9, expected=7", error)

    def test_fixture_covers_the_query_directory_exactly_once(self):
        fixture = self.repo / "bench/alloc-track/expected-rows.tsv"
        original = fixture.read_text()
        fixture.write_text(original + "q02_star3\t3\n")
        self.assertIn("duplicate row count", self.collect("17", fails=True))
        fixture.write_text(original)
        (self.repo / "bench/operators/queries/q03_chain.rq").touch()
        self.assertIn("expected rows differ", self.collect("17", fails=True))

    def test_incomplete_or_failed_readings_cannot_publish(self):
        for report in ("", REPORT.split("q02")[0], REPORT + REPORT.splitlines(True)[1],
                       REPORT.replace("13\t", "0\t"), REPORT.replace("220", ""),
                       REPORT.replace("ok", "failed"), REPORT.replace("q02_star3", "extra")):
            with self.subTest(report=report):
                self.collect("17", report=report, fails=True)
        for fault in ("late", "missing", "empty", "zero", "build"):
            with self.subTest(fault=fault):
                self.collect("17", fault=fault, fails=True)

    def test_gnu_time_reading_converts_kib_and_rejects_absence(self):
        for kib in ("123", "", "0", "unknown"):
            line = f"Maximum resident set size (kbytes): {kib}\n" if kib else ""
            result = subprocess.run(["bash", "-c", "source scripts/lib/bench-resources.sh; "
                                     "bench_time_hwm_bytes /dev/stdin"], input=line,
                                    cwd=self.repo, capture_output=True, text=True)
            if kib == "123":
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(int(result.stdout), 125952)
            else:
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")


class ResourceGates(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.current = Path(tmp.name) / "current.json"
        self.baseline = Path(tmp.name) / "baseline.json"
        shutil.copyfile(ROOT / "bench/perf-baseline.json", self.baseline)
        self.metrics = json.loads(self.baseline.read_text())["metrics"]

    def gate(self, data, update=False):
        self.current.write_text(json.dumps(data))
        args = ["--update-baseline"] if update else []
        return subprocess.run([sys.executable, ROOT / "scripts/perf-gate.py", *args,
                               self.current, self.baseline], capture_output=True, text=True,
                              env={**os.environ, "PERF_GATE_ALLOW": ""})

    def test_growth_fails_and_improvement_ratchets(self):
        smaller = []
        for name in RATCHETS:
            with self.subTest(name=name):
                cfg = self.metrics[name]
                self.assertEqual(cfg["mode"], "auto")
                self.assertGreater(cfg["floor"], 0)
                self.assertLessEqual(cfg["threshold"], 0.01)
                allowed = int(cfg["floor"] * (1 + cfg["threshold"]))
                self.assertEqual(self.gate([{"name": name, "value": allowed}]).returncode, 0)
                result = self.gate([{"name": name, "value": allowed + 1}])
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn(f"{name} [DETERMINISTIC]", result.stdout)
                smaller.append({"name": name, "value": cfg["floor"] - 1})
        self.assertEqual(self.gate(smaller, update=True).returncode, 0)
        updated = json.loads(self.baseline.read_text())["metrics"]
        for row in smaller:
            self.assertEqual(updated[row["name"]]["floor"], row["value"])

    def test_missing_or_invalid_measurement_never_sets_a_floor(self):
        saved = self.baseline.read_bytes()
        self.assertEqual(self.gate([], update=True).returncode, 3)
        duplicate = {"name": "disk_index_bytes_per_triple", "value": 10}
        self.assertEqual(self.gate([duplicate, duplicate], update=True).returncode, 1)
        for value in (None, False, 0, -1, 1.5, "100"):
            result = self.gate([{"name": "op_allocs_total", "value": value}], update=True)
            self.assertEqual(result.returncode, 1, result.stdout)
            self.assertIn("positive integer", result.stderr)
        self.assertEqual(self.baseline.read_bytes(), saved)

    def test_trends_are_labelled_and_exempt_from_both_comparisons(self):
        labels = json.loads((ROOT / "bench/dashboard/metric-labels.json").read_text())["labels"]
        self.assertFalse(self.metrics.keys() & TRENDS)
        for name in TRENDS.union(RATCHETS):
            self.assertTrue(labels[name]["label"])
            self.assertEqual(labels[name]["unit"], "count" if "allocs" in name else "bytes")
        spikes = [{"name": k, "unit": labels[k]["unit"], "value": 10**12} for k in sorted(TRENDS)]
        self.assertEqual(self.gate(spikes).returncode, 0)
        self.assertEqual(self.gate(spikes, update=True).returncode, 3)

        prior = self.current.with_name("prev-data.js")
        stable = {"name": "op_allocs_total", "unit": "count", "value": 1234}
        old = [dict(row, value=1000) for row in spikes] + [stable]
        prior.write_text(json.dumps({"entries": {"test": [{"date": i, "benches": old}
                                                          for i in range(5)]}}))
        for data, code in ((spikes + [stable], 0), ([stable], 0),
                           (spikes + [dict(stable, value=10000)], 1)):
            self.current.write_text(json.dumps(data))
            result = subprocess.run([sys.executable, ROOT / "scripts/bench_hardzone.py",
                                     "--results", self.current, "--prev-data", prior,
                                     "--suite", "test"], capture_output=True, text=True)
            self.assertEqual(result.returncode, code, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
