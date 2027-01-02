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
RETRIEVAL = {
    "introspect_build_allocs": 71, "sim_most_similar_allocs": 19, "nlq_ask_allocs": 101,
    "vectors_diskann_build_allocs": 853, "vectors_diskann_query_allocs": 29,
}
RATCHETS = ("disk_index_bytes_per_triple", "comp_disk_index_bytes_per_triple", "op_allocs_total",
            *RETRIEVAL)
TRENDS = {"load_peak_rss_bytes", "build_peak_rss_bytes", "cli_binary_bytes", "op_peak_heap_bytes"}
for query in (ROOT / "bench/operators/queries").glob("*.rq"):
    TRENDS.update((f"op_{query.stem}_allocs", f"op_{query.stem}_peak_heap_bytes"))

RING = {"serve_publish_ns": "ns/publish", "serve_ring_rebuild_ns": "ns/rebuild"}
SERVER = {"server_count_us_per_request": "us/request"}
for shape in ("mixed", "escaped", "sparse"):
    for fmt in ("json", "xml", "csv", "tsv"):
        SERVER[f"write_select_{shape}_{fmt}_ns_per_row"] = "ns/row"
for fmt in ("ntriples", "turtle", "rdfxml", "jsonld", "nquads", "trig"):
    SERVER[f"write_construct_{fmt}_ns_per_triple"] = "ns/triple"
WASM = {"wasm_load_ntriples_ns_per_triple": "ns/triple",
        "wasm_load_turtle_ns_per_triple": "ns/triple",
        "wasm_query_star_3_us": "us", "wasm_query_filter_age_us": "us"}
TIMINGS = {**RING, **SERVER, **WASM}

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
                     "scripts/lib/bench_allocations.py", "scripts/lib/bench_series.py",
                     "bench/serialize/result-rows.tsv"):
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
        self.target = self.repo / "target-installed"
        self.wasm = self.bin.parent / "wasm32-unknown-unknown/release-wasm/sparq_wasm.wasm"
        (self.repo / "retrieval.tsv").write_text(
            "".join(f"{name}\tcount\t{value}\n" for name, value in RETRIEVAL.items()))
        for batch, metrics in (("ring", RING), ("server", SERVER), ("wasm", WASM)):
            with (self.repo / f"{batch}.tsv").open("w") as out:
                for name, unit in metrics.items():
                    rows = ""
                    if name.startswith("write_"):
                        rows = "\t1024" if "_escaped_" in name else "\t4096"
                    out.write(f"{name}\t{unit}\t12.5{rows}\n")

        def stub(name, body):
            exe = self.bin / name
            exe.write_text("#!/usr/bin/env bash\nset -euo pipefail\n" + body)
            exe.chmod(0o755)

        stub("rustup", "if [[ -e target-installed ]]; then echo wasm32-unknown-unknown; fi")
        stub("node", """
[[ $1 == bench/wasm-compare/series.mjs && $(cat "$2") == stripped ]]
echo ran >> node.log
cat wasm.tsv
if [[ $FAULT == wasm ]]; then exit 1; fi
""")
        stub("cargo", """
echo "$*" >> cargo.log
case "$*" in
  'build --locked --release -q -p sparq-cli -p sparq-bench') ;;
  'build --profile release-wasm -q -p sparq-wasm --target wasm32-unknown-unknown')
    dest="$CARGO_TARGET_DIR/wasm32-unknown-unknown/release-wasm"
    mkdir -p "$dest"
    echo "${CARGO_PROFILE_RELEASE_WASM_STRIP:-stripped}" > "$dest/sparq_wasm.wasm" ;;
  'run --locked --release -q -p sparq-serve --example bench -- --ci')
    [[ $RAYON_NUM_THREADS == 1 && $SPARQ_STORE_PROFILE == raw ]]
    cat ring.tsv
    if [[ $FAULT == ring ]]; then exit 1; fi ;;
  'run --locked --release -q --manifest-path bench/serve-throughput/Cargo.toml --example ci_series')
    [[ $RAYON_NUM_THREADS == 1 && $SPARQ_STORE_PROFILE == raw ]]
    cat server.tsv
    if [[ $FAULT == server ]]; then exit 1; fi ;;
  'run --locked --release -q --manifest-path bench/alloc-track/Cargo.toml --bin alloc_track -- --operators-only --scale 2000 --iters 3')
    cat report.tsv
    if [[ $FAULT == late ]]; then exit 1; fi ;;
  'run --locked --release -q --manifest-path bench/alloc-track/Cargo.toml --example retrieval')
    [[ $RAYON_NUM_THREADS == 1 && $SPARQ_STORE_PROFILE == raw ]]
    cat retrieval.tsv
    if [[ $FAULT == retrieval ]]; then exit 1; fi ;;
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
               "GITHUB_REF": "refs/heads/test", "FAULT": fault, "WASM_BIN": str(self.wasm)}
        if fault == "no-node":
            # Simulate failed Node lookup while leaving the real shell utilities intact.
            startup = self.repo / "no-node.sh"
            startup.write_text('command() { [[ "$*" != "-v node" ]] && builtin command "$@"; }\n')
            env["BASH_ENV"] = str(startup)
        result = subprocess.run(["bash", "scripts/ci-bench.sh", *args, self.out], cwd=self.repo,
                                env=env, capture_output=True, text=True)
        if fails:
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertFalse(self.out.exists(), "a failed run left publishable output")
            return result.stderr
        self.assertEqual(result.returncode, 0, result.stderr)
        self.stderr = result.stderr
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
            self.assertEqual({k: result[k] for k in RETRIEVAL}, RETRIEVAL)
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
        self.target.touch()
        self.assertEqual(set(self.collect("--parse-only")), {"parse_ns_per_byte"})
        self.assertFalse((self.repo / "cargo.log").exists())
        self.assertFalse((self.repo / "node.log").exists())

    def test_only_full_runs_measure_all_timings_before_simd_probe(self):
        self.target.touch()
        (self.repo / "scripts/check-wasm-features.py").touch()
        det = self.collect("--deterministic-only", "17")
        self.assertFalse(det.keys() & TIMINGS.keys())
        examples = [line.split("--example ", 1)[1] for line in
                    (self.repo / "cargo.log").read_text().splitlines() if "--example" in line]
        self.assertEqual(examples, ["retrieval"])
        self.assertFalse((self.repo / "node.log").exists())
        self.assertIn("wasm_bundle_bytes", det)
        self.collect("17")
        data = json.loads(self.out.read_text())
        self.assertEqual({r["name"]: r["unit"] for r in data if r["name"] in TIMINGS}, TIMINGS)
        self.assertTrue(all(r["value"] == 12.5 for r in data if r["name"] in TIMINGS))
        self.assertEqual((self.repo / "node.log").read_text(), "ran\n")
        self.assertEqual(self.wasm.read_text().strip(), "none")

    def test_missing_tools_never_reuse_old_wasm_timings_or_artifacts(self):
        self.target.touch()
        self.assertTrue(WASM.keys() <= self.collect("17").keys())
        self.target.unlink()
        missing_target = self.collect("17")
        self.assertIn("wasm timings skipped (wasm32-unknown-unknown unavailable)", self.stderr)
        self.assertNotIn("wasm_bundle_bytes", missing_target)
        self.target.touch()
        missing_node = self.collect("17", fault="no-node")
        self.assertIn("wasm timings skipped (Node unavailable)", self.stderr)
        self.assertIn("wasm_bundle_bytes", missing_node)
        for data in (missing_node, missing_target):
            self.assertFalse(WASM.keys() & data.keys())
            self.assertTrue((SERVER.keys() | RING.keys()) <= data.keys())
        self.assertEqual((self.repo / "node.log").read_text(), "ran\n")

    def test_bad_retrieval_batches_abort_publication(self):
        self.collect("17", fault="retrieval", fails=True)
        path = self.repo / "retrieval.tsv"
        original = path.read_text()
        for bad in (original.split("\n", 1)[1], original + original,
                    original.replace("count", "us", 1), original.replace("nlq", "other"),
                    original.replace("71", "0"), original.replace("71", "1.5")):
            with self.subTest(bad=bad):
                path.write_text(bad)
                self.assertIn("ci-bench retrieval",
                              self.collect("--deterministic-only", "17", fails=True))

    def test_bad_timing_batches_abort_publication(self):
        self.target.touch()
        for fault in ("ring", "server", "wasm"):
            with self.subTest(late_error=fault):
                self.collect("17", fault=fault, fails=True)
        path = self.repo / "server.tsv"
        original = path.read_text()
        for bad in ("", original + original, original.replace("4096", "4095", 1),
                    original.replace("ns/row", "rows/s"), original.replace("12.5", "0"),
                    original.replace("12.5", "nan"), original.replace("12.5", "inf")):
            with self.subTest(bad=bad[:100]):
                path.write_text(bad)
                self.assertIn("ci-bench server", self.collect("17", fails=True))

    def test_crlf_retrieval_batch(self):
        batch = (self.repo / "retrieval.tsv").read_bytes()
        result = subprocess.run([sys.executable, "scripts/lib/bench_series.py", "retrieval"],
                                cwd=self.repo, input=batch.replace(b"\n", b"\r\n"),
                                capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, batch)

    def test_construct_uses_its_own_denominator(self):
        fixture = self.repo / "bench/serialize/result-rows.tsv"
        fixture.write_text("mixed\t4096\nescaped\t1024\nsparse\t4096\nconstruct\t3\n")
        result = subprocess.run([sys.executable, "scripts/lib/bench_series.py", "server"],
                                cwd=self.repo, input=(self.repo / "server.tsv").read_text(),
                                capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("wrong row count for write_construct", result.stderr)
        self.assertEqual(result.stdout, "")

    def test_zero_peak_cannot_publish(self):
        result = subprocess.run([sys.executable, "scripts/lib/bench_allocations.py", "0"],
                                cwd=self.repo, input=REPORT.replace("220", "0"),
                                capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("invalid allocation measurement", result.stderr)
        self.assertEqual(result.stdout, "")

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

    @unittest.skipUnless(shutil.which("node"), "Node is unavailable")
    def test_node_workloads_reject_damaged_answers(self):
        subprocess.run(["node", "--test", ROOT / "bench/wasm-compare/series.test.mjs"],
                       cwd=ROOT, check=True)

    def test_growth_fails_and_improvement_ratchets(self):
        smaller = []
        for name in RATCHETS:
            with self.subTest(name=name):
                cfg = self.metrics[name]
                self.assertEqual(cfg["mode"], "auto")
                self.assertGreater(cfg["floor"], 0)
                self.assertLessEqual(cfg["threshold"], 0.02 if name in RETRIEVAL else 0.01)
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
        self.assertFalse(self.metrics.keys() & (TRENDS | TIMINGS.keys()))
        for name in TRENDS.union(RATCHETS):
            self.assertTrue(labels[name]["label"])
            self.assertEqual(labels[name]["unit"], "count" if "allocs" in name else "bytes")
        spikes = [{"name": k, "unit": labels[k]["unit"], "value": 10**12} for k in sorted(TRENDS)]
        for name, unit in TIMINGS.items():
            rec = labels[name.removesuffix("_us")]
            self.assertTrue(rec["label"])
            self.assertEqual(rec["unit"], unit.replace("us", "µs"))
            spikes.append({"name": name, "unit": unit, "value": 10**12})
        self.assertEqual(self.gate(spikes).returncode, 0)
        self.assertEqual(self.gate(spikes, update=True).returncode, 3)

        prior = self.current.with_name("prev-data.js")
        stable = {"name": "op_allocs_total", "unit": "count", "value": 1234}
        bundle = {"name": "wasm_bundle_bytes", "unit": "bytes", "value": 1234}
        old = [dict(row, value=1000) for row in spikes] + [stable, bundle]
        prior.write_text(json.dumps({"entries": {"test": [{"date": i, "benches": old}
                                                          for i in range(5)]}}))
        for data, code in ((spikes + [stable, bundle], 0), ([stable, bundle], 0),
                           (spikes + [dict(stable, value=10000), bundle], 1),
                           (spikes + [stable, dict(bundle, value=10000)], 1)):
            self.current.write_text(json.dumps(data))
            result = subprocess.run([sys.executable, ROOT / "scripts/bench_hardzone.py",
                                     "--results", self.current, "--prev-data", prior,
                                     "--suite", "test"], capture_output=True, text=True)
            self.assertEqual(result.returncode, code, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
