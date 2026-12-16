"""Local-only tests for the resource paper gather and report."""

import csv
import hashlib
import io
import json
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
BENCH = ROOT / "scripts/bench"
sys.path.insert(0, str(BENCH))
import resource_paper_gather as gather
import resource_paper_http as client
import resource_paper_summary as summary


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
        queries = gather.sp2b_queries(5000000)
        refs = {q["id"]: q["reference"] for q in queries if q["reference"] is not None}
        self.assertEqual(len(queries), 17)
        self.assertEqual(len(refs), 9)
        self.assertEqual(refs["q08"], 493)
        self.assertEqual(refs["q03c"], 0)
        self.assertIs(refs["q12a"], True)
        self.assertIs(refs["q12b"], True)
        self.assertIs(refs["q12c"], False)
        q = {"kind": "ASK", "reference": False}
        results = summary.compare(q, {"A": [dict(t, boolean=False) for t in votes()]}, 1)
        self.assertTrue(results["A"]["validated"])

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
