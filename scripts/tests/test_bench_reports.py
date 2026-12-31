"""Check that incomplete runs cannot publish comparisons or reusable verdicts."""

import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

BENCH = Path(__file__).resolve().parents[2] / "bench"


def run(*args, **env):
    return subprocess.run(args, env=dict(os.environ, **env), capture_output=True,
                          text=True, timeout=10)


class ReportTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def test_strict(self):
        probes = self.root / "probes"
        probes.write_text('{"id":"p01","kind":"SC"}\n')
        sessions = self.root / "sessions"
        out = self.root / "scores"
        cmd = (sys.executable, BENCH / "fo-km/stability_analyze.py", sessions,
               "--probes", probes, "--json", out)
        for answer in ("", "p01: CONTINUANT\nunknown"):
            with self.subTest(answer=answer):
                sessions.write_text(json.dumps(dict(model="a", arm="gufo", answer=answer)))
                result = run(*cmd, "--strict")
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn("--strict", result.stdout)
                self.assertEqual(("cs SC/US" in result.stdout, out.exists()), (False, False))
        self.assertEqual(run(*cmd).returncode, 0)
        self.assertEqual(json.loads(out.read_text())["a|gufo"]["unparsed_lines"], 1)

    def test_mon(self):
        script = (BENCH / "inference/eye-comparison.sh").read_text()
        start = script.index("mon() {")
        mon = script[start:script.index("\n}", start) + 2]
        good = run("bash", "-c", mon + '\nt=$(mon 1 true) && echo "$t"')
        self.assertEqual(good.returncode, 0)
        self.assertGreaterEqual(float(good.stdout), 0)
        bad = run("bash", "-c", mon + '\nt=$(mon 1 false) && echo "$t"')
        self.assertEqual((bad.returncode, bad.stdout), (1, ""))

    def test_lws(self):
        raw, out = self.root / "raw", self.root / "out"
        before = "BEFORE 2 alloc ops\n"
        delta = "DELTA -1 alloc ops (50% fewer)\n"
        data = before + "AFTER 1 alloc ops\n" + delta
        for profile in ("debug", "release"):
            cmd = (sys.executable, BENCH / "lws-core-readpath/emit_envelope.py",
                   "--input", raw, "--output", out, "--revision", "a",
                   "--rustc", "b", "--profile", profile)
            raw.write_text(data)
            with self.subTest(profile=profile):
                self.assertEqual(run(*cmd).returncode, 0)
                flags = " --release" if profile == "release" else ""
                self.assertEqual(json.loads(out.read_text())["command"],
                                 f"cargo run -p sparq-lws-core{flags} --example read_response_alloc_microbench")
        for extra in (before, delta):
            with self.subTest(extra=extra):
                raw.write_text(data + extra)
                self.assertNotEqual(run(*cmd).returncode, 0)


class QLeverTests(unittest.TestCase):
    def test_comparisons(self):
        for suite in ("olympics", "100m", "synthetic"):
            spec = importlib.util.spec_from_file_location("compare", BENCH / f"qlever-{suite}/compare.py")
            mod = importlib.util.module_from_spec(spec)
            with patch.object(sys, "argv", ["compare.py", "1"]):
                spec.loader.exec_module(mod)
            with self.subTest(suite=suite, case="endtoend"), tempfile.TemporaryDirectory() as tmp:
                queries = Path(tmp) / "queries"
                queries.mkdir()
                (queries / "q.rq").write_text("SELECT (COUNT(*) AS ?c) WHERE { ?s ?p ?o }")

                def bench(path, mode):
                    self.assertEqual(path, queries)
                    return {"q": {"json": ("128", "5000"), "count": ("1", "10")}[mode]}, ""

                with (patch.object(mod, "HERE", Path(tmp)), patch.object(mod, "sparq_bench", bench),
                      patch.object(mod, "qlever_run", return_value=(1, "42", 3)),
                      patch.object(mod, "report") as report, contextlib.redirect_stdout(io.StringIO())):
                    mod.run_endtoend()
                    report.assert_called_once_with([("q", "1", 1, True, 5, 3)])
            for meta in ({"result-size-total": 0}, {"query-time-ms": 1},
                         {"query-time-ms": "NaN", "result-size-total": 0}):
                with self.subTest(suite=suite, meta=meta):
                    mod.http = lambda data: json.dumps({"meta": meta})
                    with self.assertRaises((SystemExit, ValueError)):
                        mod.qlever_run("q")
            mod.http = lambda data: '{"meta":{"query-time-ms":0},"results":{"bindings":[]}}'
            self.assertEqual(mod.qlever_run("q"), (0, None, 0))
            with self.subTest(suite=suite, case="cold cache"):
                with patch.object(mod, "http", side_effect=[OSError(), "{}"]):
                    with self.assertRaises(OSError):
                        mod.clear_cache()
            with self.subTest(suite=suite, case="counts"):
                output = io.StringIO()
                with contextlib.redirect_stdout(output), self.assertRaises(SystemExit):
                    mod.report([("q", 1, 2, False, 1, 2)])
                self.assertNotIn("geomean", output.getvalue())
            with self.subTest(suite=suite, case="inconsistent"):
                mod.ITERS = 2
                mod.clear_cache = lambda: None
                replies = iter(['{"meta":{"result-size-total":1,"query-time-ms":1}}',
                                '{"meta":{"result-size-total":2,"query-time-ms":2}}'])
                mod.http = lambda data: next(replies)
                with self.assertRaises(SystemExit):
                    mod.qlever_run("q")
            with self.subTest(suite=suite, case="empty"):
                with contextlib.redirect_stdout(io.StringIO()), self.assertRaises(SystemExit):
                    mod.report([])
            with tempfile.TemporaryDirectory() as tmp:
                query_dir = Path(tmp)
                (query_dir / "q.rq").touch()
                row = "q\t1\t2\n"
                for data in (row, row + row, row + "x\t1\t2\n", "q\tERROR\tfailed\n"):
                    fake = subprocess.CompletedProcess([], 0, data, "")
                    with self.subTest(suite=suite, output=data), patch.object(subprocess, "run", return_value=fake):
                        if data == row:
                            self.assertEqual(mod.sparq_bench(query_dir, "count")[0], {"q": ("1", "2")})
                        else:
                            with self.assertRaises(SystemExit):
                                mod.sparq_bench(query_dir, "count")


if __name__ == "__main__":
    unittest.main()
