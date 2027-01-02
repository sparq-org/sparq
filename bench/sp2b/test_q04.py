"""Run the shared HTTP query loop offline with the CLI evaluating each POST."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
DATA = """
@prefix bench: <http://localhost/vocabulary/bench/> .
@prefix dc: <http://purl.org/dc/elements/1.1/> .
@prefix foaf: <http://xmlns.com/foaf/0.1/> .
@prefix swrc: <http://swrc.ontoware.org/ontology#> .
<urn:a> foaf:name "Alice" .
<urn:b> foaf:name "Bob" .
<urn:c> foaf:name "Carol" .
<urn:first> a bench:Article ; dc:creator <urn:a>, <urn:b>, <urn:c> ; swrc:journal <urn:j> .
<urn:second> a bench:Article ; dc:creator <urn:a> ; swrc:journal <urn:j> .
"""

# Both adapter transports send form data. Only replace the connection.
TRANSPORT = """
import http.client, io, json, os, subprocess, urllib.parse, urllib.request

counts = iter(os.environ.get("Q04_REPLIES", "").split(","))

def response(body):
    query = urllib.parse.parse_qs(body)["query"][0]
    data = subprocess.check_output([os.environ["CLI"], "query", "data.ttl", "turtle",
                                    query, "--format", "json"])
    if os.environ.get("Q04_REPLIES"):
        obj = json.loads(data)
        obj["results"]["bindings"][0]["n"]["value"] = next(counts)
        data = json.dumps(obj).encode()
    reply = io.BytesIO(data)
    reply.status = 200
    return reply

class Connection:
    def __init__(self, *args, **kwargs):
        pass
    def request(self, method, path, body, headers):
        self.body = body
    def getresponse(self):
        return response(self.body)
    def close(self):
        pass

http.client.HTTPConnection = Connection
urllib.request.urlopen = lambda req, timeout: response(req.data.decode())
"""


class Q04(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        (self.work / "data.ttl").write_text(DATA)
        (self.work / "sitecustomize.py").write_text(TRANSPORT)
        (self.work / "queries").mkdir()
        shutil.copy(ROOT / "bench/sp2b/queries/q04.rq", self.work / "queries")

    def run_query(self, mode, compute=False, counts=None):
        env = dict(os.environ, PYTHONPATH=str(self.work), ROOT=str(ROOT),
                   CLI=str(ROOT / "target/debug/sparq-cli"), HTTP_PROFILE="0")
        env.pop("SP2B_Q04_COMPUTE", None)
        env["Q04_REPLIES"] = ",".join(counts or [])
        env["Q04_ITERS"] = "2" if counts else "1"
        if compute:
            env["SP2B_Q04_COMPUTE"] = "1"
        result = subprocess.run(["bash", "-c", """
set -euo pipefail
source "$ROOT/scripts/lib/same-box.sh"
sb_init test
TMP=$PWD
ENDPOINT=http://example.test/
ITERS=$Q04_ITERS
QUERIES_DIR=queries
OUT_TSV=out.tsv
sb_http_queries test 15 "$1"
""", "test", mode], env=env, cwd=self.work, capture_output=True, text=True)
        if counts:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("q04_count\tERROR\t", (self.work / "out.tsv").read_text())
            return (self.work / "adapter.err").read_text()
        self.assertEqual(result.returncode, 0, result.stderr)
        return (self.work / "out.tsv").read_text().strip().split("\t")

    def test_wrong_intermediate_count_never_gets_a_timing(self):
        for mode, counts in (
            ("plain", ["0", "3"]),
            ("decimal", ["0", "3"]),
            ("profile", ["0", "3", "3", "3"]),
            ("profile", ["3", "3", "0", "3"]),
            ("profile", ["0", "0", "3", "3"]),
        ):
            with self.subTest(mode=mode, counts=counts):
                error = self.run_query(mode, compute=True, counts=counts)
                self.assertIn("count drifted across iterations", error)

    def test_count_of_distinct_pairs(self):
        original = self.run_query("plain")
        self.assertEqual(original[:2], ["q04", "3"])
        for mode in ("plain", "profile", "decimal"):
            with self.subTest(mode=mode):
                wrapped = self.run_query(mode, compute=True)
                self.assertEqual(wrapped[:2], ["q04_count", original[1]])
                self.assertEqual(len(wrapped), 6 if mode == "profile" else 3)

        (self.work / "queries/q04.rq").write_text("SELECT (42 AS ?n) WHERE {}")
        self.assertEqual(self.run_query("plain", compute=True)[:2], ["q04", "1"])


if __name__ == "__main__":
    unittest.main()
