"""Local-only tests for the resource paper gather and report."""

import csv
import hashlib
import io
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from contextlib import redirect_stdout
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from itertools import count
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[2]
BENCH = ROOT / "scripts/bench"
sys.path.insert(0, str(BENCH))
import resource_paper_gather as gather
import resource_paper_http as client
import resource_paper_summary as summary

SP2B_SHA256 = "a434c1e2eab38854d5190124c05eb4e9d42f0983fe354c82552948a4844a1afa"


def select(rows):
    body = json.dumps({"head": {}, "results": {"bindings": rows}}).encode()
    return client.normalize(io.BytesIO(body), len(body), "SELECT")


class ResultTest(unittest.TestCase):
    def test_multiset(self):
        row = {"z": {"type": "bnode", "value": "b1"}, "a": {"type": "literal", "value": 'ab"]\n'}}
        other = {"z": {"type": "uri", "value": "http://test/"}}
        want = hashlib.sha256((r'?a="ab\"]\n"' + "\t?z=_:b\n" + "?z=<http://test/>\n" * 2).encode())
        actual = select([other, row, other])
        self.assertEqual(actual, {"rows": 3, "sha256": want.hexdigest()})
        row["a"]["datatype"] = client.XSD_STRING
        row["z"]["value"] = "other"
        self.assertEqual(actual, select([dict(reversed(list(row.items()))), other, other]))
        self.assertNotEqual(actual, select([row, other]))
        self.assertEqual(select([]), {"rows": 0, "sha256": hashlib.sha256(b"").hexdigest()})
        self.assertEqual(client.term({"type": "literal", "value": "a", "xml:lang": "EN"}), '"a"@en')
        self.assertEqual(
            client.term({"type": "typed-literal", "value": "1", "datatype": "urn:t"}), '"1"^^<urn:t>'
        )

    def test_spill_matches_in_memory_across_buffer_boundaries(self):
        rows = [{"x": {"type": "literal", "value": str(i) + 'é"]'}} for i in range(100)]
        expected = select(rows)
        with patch.object(client, "SMALL", 256), patch.object(client, "CHUNK", 99):
            self.assertEqual(select(rows[::-1]), expected)
        with self.assertRaises(ValueError):
            list(client.large_bindings(io.StringIO('{"results":{"bindings":[{},')))
        with self.assertRaises(ValueError):
            client.normalize(io.BytesIO(b'{"boolean":"false"}'), 19, "ASK")

    def test_server_timeout_and_truncation(self):
        headers = {}
        response = SimpleNamespace(status=200, getheader=headers.get, reason="partial")
        body = io.BytesIO(b"partial response")
        headers["X-SQL-State"] = "S1TAT"
        with self.assertRaises(TimeoutError):
            client.check_response(response, body)
        headers.clear()
        response.status = 206
        with self.assertRaises(TimeoutError):
            client.check_response(response, body)
        body = io.BytesIO(b"query timed out")
        response.status = 503
        with self.assertRaisesRegex(TimeoutError, "timed out"):
            client.check_response(response, body)
        response.status = 200
        headers["X-SPARQL-MaxRows"] = "10000"
        with self.assertRaisesRegex(ValueError, "truncated"):
            client.check_response(response, body)
        headers["X-SPARQL-MaxRows"] = "0"
        client.check_response(response, body)

    def test_wall_deadline_and_recovery(self):
        closed_mid_response = threading.Event()

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_):
                pass

            def do_POST(self):
                self.rfile.read(int(self.headers["Content-Length"]))
                self.server.requests += 1
                index = self.server.requests
                body = b'{"boolean":false}' if index != 4 else b"bad query"
                self.send_response(400 if index == 4 else 200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                if index == 1:
                    # Every byte arrives before the idle timeout.
                    for b in body:
                        try:
                            self.wfile.write(bytes([b]))
                        except OSError:
                            closed_mid_response.set()
                            break
                        time.sleep(0.04)
                else:
                    self.wfile.write(body)

        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            server.requests = 0
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                results = list(
                    client.trials(
                        f"http://127.0.0.1:{server.server_port}/", {"kind": "ASK", "text": "ASK {}"}, 0.25, {}
                    )
                )
            finally:
                server.shutdown()
        self.assertTrue(closed_mid_response.wait(1), "client waited for the entire trickling body")
        self.assertEqual([t["status"] for t in results], ["timeout", "ok", "ok", "error"])
        self.assertEqual([t["phase"] for t in results], ["warmup", "timed", "timed", "timed"])
        self.assertIsNone(results[0]["latency_ms"])
        self.assertIsNone(results[0]["boolean"])
        self.assertIs(results[1]["boolean"], False)
        self.assertFalse(results[1]["reused"])
        self.assertTrue(results[2]["reused"])
        self.assertIn("bad query", results[3]["message"])


class MemoryTest(unittest.TestCase):
    def test_loader_identity_below_timeout(self):
        # A renamed executable with the recipe's argv. Keep it alive on stdin after the marker.
        # Bash, because coreutils can be one binary that refuses to run under another name.
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "resource-paper-oxigraph-v0.5.9"
            shutil.copy("/bin/bash", exe)
            for mode in ("load", "serve-read-only"):
                (Path(tmp) / mode).write_text("echo ready; read -r\n")
                with subprocess.Popen(
                    ["timeout", "5", exe, mode, "-"], cwd=tmp, stdin=subprocess.PIPE, stdout=subprocess.PIPE
                ) as proc:
                    self.assertEqual(proc.stdout.readline(), b"ready\n")
                    self.assertIsNone(gather.loader_peak(proc.pid, "/bin/bash"))
                    peak = gather.loader_peak(proc.pid, exe)
                    if mode == "load":
                        self.assertGreater(peak, 0)
                    else:
                        self.assertIsNone(peak)

    def test_separate_loaders_require_both_peaks(self):
        for engine in ("oxigraph", "fuseki", "qlever"):
            for offline, server, expected in [(None, 1, None), (1, None, None), (2, 1, 2), (1, 2, 2)]:
                ready = Mock()
                ready.exists.side_effect = [False, True]
                ready.read_text.return_value = "http://localhost\n123\n"
                doc = {"engine": engine, "deadline_s": 1, "config": {"params": {}}}
                env = {"QLEVER_INDEX_NAME": "index"}
                if engine == "oxigraph":
                    env["OXIGRAPH_BIN"] = "/tmp/renamed"
                load = {}
                with (
                    patch.object(gather, "Server"),
                    patch.object(gather, "trials", return_value=[{"status": "ok", "rows": 1}]),
                    patch.object(gather, "loader_peak", return_value=offline) as loader,
                    patch.object(gather, "vm_hwm", return_value=server),
                    patch.object(gather, "docker_peak", side_effect=[offline, server]),
                    patch.object(gather, "docker_settings"),
                    patch.object(time, "sleep"),
                ):
                    gather.wait_ready(
                        Mock(pid=123, poll=lambda: None), ready, env, doc, time.monotonic(), load
                    )
                if engine == "oxigraph":
                    loader.assert_called_once_with(123, env["OXIGRAPH_BIN"])
                self.assertEqual(load["offline_peak_bytes"], offline)
                self.assertEqual(load["server_peak_bytes"], server)
                self.assertEqual(load["peak_bytes"], expected)
                self.assertIs(load["peak_unavailable"], expected is None)
                self.assertIsNotNone(load["seconds"])
        self.assertEqual(summary.load_peak("virtuoso", {"server_peak_bytes": 1}), 1)

    def test_memory_max(self):
        with patch.dict(os.environ, {}, clear=True):
            with patch.object(Path, "read_text", return_value="MemTotal:       12345 kB\n"):
                self.assertEqual(gather.memory_max(), 12345 * 1024 * 3 // 4)
            for value, expected in [("123", 123), ("2K", 2048), ("3m", 3 << 20), ("1G", 1 << 30)]:
                os.environ["RESOURCE_PAPER_MEMORY_MAX"] = value
                self.assertEqual(gather.memory_max(), expected)
            for value in ("0", "0M", "-1", "2GB", "1.5G", "75%"):
                os.environ["RESOURCE_PAPER_MEMORY_MAX"] = value
                with self.assertRaisesRegex(ValueError, "RESOURCE_PAPER_MEMORY_MAX"):
                    gather.memory_max()

    def test_native_scope_and_fallback(self):
        path = Path("data.ttl")
        with (
            patch.dict(os.environ, RESOURCE_PAPER_MEMORY_MAX="1K"),
            patch.object(os, "geteuid", return_value=0) as uid,
            patch.object(gather.shutil, "which", return_value="/bin/systemd-run") as binary,
            patch.object(Path, "is_dir", return_value=True) as manager,
        ):
            for engine in ("sparq", "oxigraph", "fuseki"):
                config, env = gather.configuration(engine, 10)
                cmd = gather.recipe_command(engine, path, config, env)
                scope = ["systemd-run", "--scope", "--quiet", "-p", "MemoryMax=1024", "-p", "MemorySwapMax=0"]
                self.assertEqual(cmd, scope + gather.command(engine, path))
                self.assertEqual(config["memory_limit"], "systemd")
                self.assertEqual(config["memory_max_bytes"], 1024)
            for mock, value in [(uid, 1000), (binary, None), (manager, False)]:
                old, mock.return_value = mock.return_value, value
                config, env = gather.configuration("sparq", 10)
                cmd = gather.recipe_command("sparq", path, config, env)
                self.assertEqual(cmd, gather.command("sparq", path))
                self.assertEqual(config["memory_limit"], "uncapped")
                self.assertIsNone(config["memory_max_bytes"])
                mock.return_value = old

    def test_docker_recipe_limits_are_opt_in(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "data.ttl"
            path.touch()
            docker = Path(tmp) / "docker"
            docker.write_text(
                "#!/bin/bash\n"
                'if [[ $1 == inspect ]]; then echo true; fi\n'
                "[[ $1 == run ]] || exit 0\n"
                'echo "$*" >> "$LOG"\n'
                'while [[ $# -gt 1 && $1 != --cidfile ]]; do shift; done\n'
                'if [[ $1 == --cidfile ]]; then echo test-id > "$2"; fi\n'
            )
            docker.chmod(0o755)
            log = Path(tmp) / "calls"
            for engine, runs in [("qlever", 2), ("virtuoso", 1)]:
                for capped in (False, True):
                    log.write_text("")
                    env = {
                        "PATH": tmp + os.pathsep + os.environ["PATH"],
                        "LOG": str(log),
                        "SAME_BOX_PREPULLED": "1",
                        "SAME_BOX_CLIENT": "true",
                        "QLEVER_MIN_FREE_GB": "0",
                        "VIRTUOSO_MIN_FREE_GB": "0",
                    }
                    cmd = gather.command(engine, path)
                    if capped:
                        config = {"memory_requested_bytes": 12345678}
                        cmd = gather.recipe_command(engine, path, config, env)
                        self.assertEqual(config["memory_limit"], "docker")
                        self.assertEqual(config["memory_max_bytes"], 12345678)
                    subprocess.run(cmd, env=env, check=True, capture_output=True, timeout=10)
                    calls = log.read_text().splitlines()
                    self.assertEqual(len(calls), runs)
                    for call in calls:
                        flags = [arg for arg in call.split() if arg.startswith("--memory")]
                        self.assertEqual(
                            flags, ["--memory=12345678", "--memory-swap=12345678"] if capped else []
                        )

    def test_oom_evidence(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(gather, "output", return_value=""):
            group = Path(tmp)
            events = group / "memory.events"
            events.write_text("oom_kill 2\n")
            (group / "memory.max").write_text("4096\n")
            server = gather.Server("sparq", "123")
            config = {"memory_limit": "systemd", "memory_max_bytes": 4097}
            with patch.object(gather, "cgroup", return_value=group):
                server.watch_memory(config)
            self.assertEqual(config["memory_max_bytes"], 4096)
            self.assertFalse(server.oom_killed())
            events.write_text("oom_kill 3\n")
            self.assertTrue(server.oom_killed())
        with patch.object(gather, "output", return_value="Out of memory: Killed process 123 (test)"):
            self.assertTrue(gather.kernel_oom(123, "now"))
            self.assertFalse(gather.kernel_oom(12, "now"))


class RecoveryTest(unittest.TestCase):
    def test_container_exit_after_disconnect(self):
        doc = {
            "suite": "sp2b",
            "engine": "qlever",
            "deadline_s": 1,
            "config": {"timed_trials": 3, "params": {}},
            "trials": [],
        }
        query = {"id": "q", "text": "ASK {}", "kind": "ASK"}
        server = gather.Server("qlever", "container")
        # A live timeout and a live HTTP error precede a dropped connection.
        responses = [
            {"status": "timeout"},
            {"status": "error", "http_status": 400},
            {"status": "error"},
            {"status": "ok"},
        ]
        with (
            patch.object(client, "request", side_effect=responses),
            patch.object(gather, "output", side_effect=["true false 123"] * 3 + ["false true 0"]),
            patch.object(gather, "step"),
            patch.object(gather, "save"),
            patch.object(time, "sleep"),
        ):
            self.assertFalse(gather.run_instance(doc, query, "http://localhost", server, None))
        statuses = [t["status"] for t in doc["trials"]]
        self.assertEqual(statuses, ["timeout", "error", "crashed", "crashed-not-run"])
        self.assertTrue(doc["trials"][2]["oom"])

    def test_mid_query_exit_restart_limit_and_coverage(self):
        # Use the actual recipe and its blocking callback. Only the server
        # exits mid-request, so watching the recipe PID would miss the crash.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            server = root / "server"
            server.write_text("""#!/usr/bin/env python3
import os, sys
from http.server import BaseHTTPRequestHandler, HTTPServer

class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        if b"die" in data or (b"timed" in data and self.server.warmed):
            os._exit(1)
        self.server.warmed = b"timed" in data
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"results":{"bindings":[{}]}}')

HTTPServer(("127.0.0.1", int(sys.argv[2].split(":")[1])), Handler).serve_forever()
""")
            server.chmod(0o755)
            with socket.socket() as sock:
                sock.bind(("127.0.0.1", 0))
                port = str(sock.getsockname()[1])

            def workload(suite, work):
                path = work / suite / "data.ttl"
                path.parent.mkdir()
                path.touch()
                names = ["timed", "next"]
                if suite == "sp2b":
                    names += ["die1", "die2", "die3", "skip1", "skip2"]
                queries = [
                    {"id": k, "text": k, "kind": "SELECT", "template": k, "reference": 1} for k in names
                ]
                return path, {"suite": suite, "scale": 1, "corpus": {}, "queries": queries, "deadline_s": 2}

            setup = {"SPARQ_SERVER_BIN": str(server), "SPARQ_HTTP_PORT": port, "OXIGRAPH_BIN": "/bin/false"}
            self.addCleanup(signal.signal, signal.SIGTERM, signal.getsignal(signal.SIGTERM))
            with (
                patch.dict(os.environ, GATHER_DIR=tmp, HOST_LABEL="local", ENGINES="sparq oxigraph"),
                patch.object(gather, "OUT", root),
                patch.object(gather, "workload", workload),
                patch.object(gather, "prepare", return_value=({}, setup)),
                patch.object(os, "geteuid", return_value=1000),
                patch.object(gather, "kernel_oom", side_effect=[False, True, False, False, False]),
                # Six server loads. The Oxigraph loader adds a call if it is sampled before it exits.
                patch.object(gather, "vm_hwm", side_effect=count(1)),
                redirect_stdout(io.StringIO()),
                self.assertLogs(level="ERROR"),
            ):
                gather.main()

            doc = json.loads((root / "sp2b-sparq.json").read_text())
            trials = doc["trials"]
            self.assertEqual(
                [t["status"] for t in trials[:8]],
                ["ok", "crashed", "crashed-not-run", "crashed-not-run"] + ["ok"] * 4,
            )
            crashes = [(t["instance"], t["trial"], t.get("oom")) for t in trials if t["status"] == "crashed"]
            self.assertEqual(
                crashes, [("timed", 1, False), ("die1", 0, True), ("die2", 0, False), ("die3", 0, False)]
            )
            # The synthetic SP²Bench corpus has no reference and only one surviving voter.
            self.assertTrue(doc["checks"]["next"]["unverified"])
            self.assertEqual(doc["load"]["peak_bytes"], 1)
            loads = doc["restart_loads"]
            self.assertEqual([r["before_instance"] for r in loads], ["next", "die2", "die3"])
            self.assertTrue(all(r["seconds"] is not None for r in [doc["load"], *loads]))
            skipped = [t["instance"] for t in trials if t["status"] == "skipped-after-crashes"]
            self.assertEqual(skipped, ["skip1"] * 4 + ["skip2"] * 4)
            self.assertEqual(doc["status"], "error")
            # A subsequent recipe failure must not prevent a fresh restart budget in the next suite.
            self.assertIn("recipe exited", json.loads((root / "sp2b-oxigraph.json").read_text())["message"])
            following = json.loads((root / "watdiv-sparq.json").read_text())
            self.assertEqual(following["status"], "ok", following.get("message"))
            self.assertTrue(following["checks"]["next"]["validated"])
            report = (root / "summary.md").read_text()
            self.assertIn("| Errors | Timeouts | Crashed | OOM | Skipped after crashes |", report)
            self.assertIn("| sp2b (1) | sparq | error | 0/7 | — | 0 | 0 | 0 | 4 | 1 | 2 | 1 |", report)
            with (root / "trials.csv").open() as f:
                flagged = [t["instance"] for t in csv.DictReader(f) if t["oom"] == "True"]
            self.assertEqual(flagged, ["die1"])


def votes(letter="a"):
    return [
        {
            "instance": "q",
            "trial": i,
            "phase": "timed",
            "status": "ok",
            "rows": 0,
            "sha256": letter * 64,
            "latency_ms": ms,
        }
        for i, ms in enumerate([7, 1, 3], 1)
    ]


class ReportTest(unittest.TestCase):
    def test_reference_and_ask(self):
        queries = gather.sp2b_queries(SP2B_SHA256)
        refs = {q["id"]: q["reference"] for q in queries if q["reference"] is not None}
        self.assertEqual(len(queries), 17)
        self.assertEqual(len(refs), 9)
        self.assertEqual(
            {k: v for k, v in refs.items() if type(v) is int},
            {"q01": 1, "q03c": 0, "q08": 656, "q09": 4, "q10": 656, "q11": 10},
        )
        for q in queries:
            (path,) = summary.SP2B.glob(f"queries*/{q['id']}.rq")
            self.assertEqual(q["sha256"], gather.digest(path))
        self.assertIs(refs["q12a"], True)
        self.assertIs(refs["q12b"], True)
        self.assertIs(refs["q12c"], False)
        q = {"kind": "ASK", "reference": False}
        results = summary.compare(q, {"A": [dict(t, boolean=False) for t in votes()]}, 1)
        self.assertTrue(results["A"]["validated"])

    def test_unmatched_hashes_fall_back_to_majority_per_query(self):
        self.assertTrue(all(q["reference"] is None for q in gather.sp2b_queries("0" * 64)))
        queries = gather.sp2b_queries(SP2B_SHA256)
        by_id = {q["id"]: q for q in queries}
        by_id["q08"]["text"] += "\n"
        # A changed file can also have a consistent recorded hash of its own.
        by_id["q09"]["text"] += "\n"
        by_id["q09"]["sha256"] = hashlib.sha256(by_id["q09"]["text"].encode()).hexdigest()
        by_id["q10"]["sha256"] = "0" * 64
        summary.set_sp2b_references(queries, SP2B_SHA256)
        self.assertIsNone(by_id["q08"]["reference"])
        self.assertIsNone(by_id["q09"]["reference"])
        self.assertIsNone(by_id["q10"]["reference"])
        self.assertIs(by_id["q12c"]["reference"], False)
        checks = summary.compare(by_id["q08"], {"A": votes(), "B": votes(), "C": votes("b")}, 3)
        self.assertTrue(checks["A"]["validated"])
        self.assertFalse(checks["A"]["reference_match"])
        self.assertTrue(checks["C"]["disagreement"])

    def test_legacy_summary_rechecks_references_and_incomplete_peak(self):
        q = next(q for q in gather.sp2b_queries(SP2B_SHA256) if q["id"] == "q08")
        del q["sha256"]
        q["reference"] = 493
        doc = {
            "schema": "resource-paper-v1",
            "suite": "sp2b",
            "scale": 5000000,
            "engine": "oxigraph",
            "engines": ["oxigraph"],
            "status": "ok",
            "git_commit": "test",
            "run": "g",
            "machine": {"host_label": "local"},
            "deadline_s": 1,
            "corpus": {"sha256": SP2B_SHA256},
            "queries": [q],
            "trials": [dict(t, instance="q08", rows=656) for t in votes()],
            "load": {"peak_bytes": 1, "server_peak_bytes": 1, "offline_peak_bytes": None},
        }
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for rows, delta in [
                (656, "validated -1, reference matches -1, disagreements +1"),
                (493, "validated +1, reference matches +1, disagreements -1"),
            ]:
                for trial in doc["trials"]:
                    trial["rows"] = rows
                (root / "old.json").write_text(json.dumps(doc))
                with redirect_stdout(io.StringIO()) as report:
                    summary.summarize(root, root / "trials.csv")
                self.assertIn("Table V", report.getvalue())
                self.assertIn("q08 (656 → 493)", report.getvalue())
                self.assertIn(delta, report.getvalue())
                self.assertIn("common set changes for q08", report.getvalue())
                self.assertIn("| oxigraph | — | unavailable |", report.getvalue())
                with (root / "trials.csv").open() as f:
                    trial = next(csv.DictReader(f))
                self.assertEqual(trial["reference"], "656")
                self.assertEqual(trial["validated"], str(rows == 656))

    def test_majority_and_hash_disputes(self):
        q = {"kind": "SELECT", "reference": 0}
        raw = {"A": votes(), "B": votes("b")}
        tie = summary.compare(q, raw, 2)
        self.assertTrue(tie["A"]["reference_match"])
        self.assertTrue(tie["A"]["disagreement"])
        self.assertFalse(tie["B"]["validated"])
        raw["C"] = votes()
        q["reference"] = None
        raw["C"].append({"trial": 0, "phase": "warmup", "status": "error"})
        majority = summary.compare(q, raw, 3)
        self.assertTrue(majority["A"]["validated"])
        self.assertEqual(majority["A"]["median_ms"], 3)
        self.assertTrue(majority["B"]["disagreement"])
        self.assertEqual(majority["A"]["same_count_or_boolean"], ["B", "C"])
        self.assertEqual(majority["A"]["same_answer"], ["C"])
        self.assertFalse(majority["C"]["error"])
        raw["C"][1]["status"] = "timeout"
        raw["B"][1]["rows"] = 9
        failed = summary.compare(q, raw, 3)
        self.assertTrue(failed["A"]["unverified"])
        self.assertTrue(failed["B"]["disagreement"])
        self.assertTrue(failed["C"]["timeout"])
        self.assertIsNone(failed["C"]["median_ms"])
        self.assertFalse(any(c["validated"] for c in failed.values()))

    def test_reference_mismatch_overrules_majority_and_missing_trial(self):
        q = {"kind": "SELECT", "reference": 9}
        raw = {"A": votes(), "B": votes(), "C": votes()[:2]}
        checks = summary.compare(q, raw, 3)
        self.assertFalse(any(c["validated"] for c in checks.values()))
        self.assertTrue(checks["A"]["disagreement"])
        self.assertIsNone(checks["C"]["median_ms"])
        q["reference"] = None
        self.assertFalse(summary.compare(q, raw, 5)["A"]["validated"])

    def test_template_weights(self):
        stats = summary.latency_stats(
            {"x": 1, "y": 4, "z": 8, "w": 42}, {"x", "y", "z"}, {"x": "A", "y": "A", "z": "B", "w": "C"}
        )
        self.assertEqual(stats[:3], (6, 1, 42))
        self.assertAlmostEqual(stats[3], 4)
        self.assertEqual(stats[4:], (3, 2))

    def test_summary_cli_with_skipped_engine(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            for engine in ["A", "B", "C"]:
                doc = {
                    "schema": "resource-paper-v1",
                    "suite": "watdiv",
                    "scale": 1,
                    "engine": engine,
                    "engines": ["A", "B", "C"],
                    "git_commit": "test",
                    "run": "g",
                    "machine": {"host_label": "local"},
                    "deadline_s": 10,
                    "corpus": {"sha256": "abc"},
                    "queries": [{"id": "q", "kind": "SELECT", "template": "Q", "reference": None}],
                    "trials": votes() if engine != "C" else [],
                    "status": "skipped" if engine == "C" else "ok",
                }
                (root / f"{engine}.json").write_text(json.dumps(doc))
            markdown = subprocess.check_output(
                [sys.executable, BENCH / "resource_paper_summary.py", root], text=True
            )
            self.assertIn("| watdiv (1) | A | ok | 1/1 |", markdown)
            self.assertIn("| watdiv (1) | C | skipped | 0/1 |", markdown)
            self.assertIn("| watdiv (1) | B | 3 | 3 | 3 | — | 0 | 0 |", markdown)
            with (root / "trials.csv").open() as f:
                raw = list(csv.DictReader(f))
            self.assertEqual(len(raw), 6)
            self.assertEqual(raw[-1]["validated"], "True")
            with self.assertRaisesRegex(ValueError, "corpus"):
                summary.crosscheck({"A": doc, "B": dict(doc, corpus={"sha256": "def"})})


if __name__ == "__main__":
    unittest.main()
