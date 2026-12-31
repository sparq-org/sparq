"""Check result envelopes with local stand-ins for the gather commands."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1]


class Gather(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="test gather ")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.shapes = self.root / "shape files"
        self.shapes.mkdir()
        self.adapters = self.root / "scripts/bench-adapters"
        self.adapters.mkdir(parents=True)
        self.out = self.root / "bench/competitor-results"
        self.out.mkdir(parents=True)
        self.script = shutil.copy(SCRIPTS / "gather-competitors.sh", self.adapters.parent)
        shutil.copy(SCRIPTS.parent / "bench/competitors.json", self.root / "bench")
        self.env = dict(PATH=f"{self.root}:{os.environ['PATH']}", PYTHONPATH=tmp.name,
                        MIN_FREE_GB="0", SHACL_DATA="data.ttl", SHACL_SHAPES=self.shapes,
                        PYTHONDONTWRITEBYTECODE="1")
        for name in ("rdflib", "pyserini", "beir"):
            (self.root / f"{name}.py").touch()
        self.stub("node", """echo '{"engine":"rdf-validate-shacl","conforms":true,"violations":0,"validate_us":1}' >&2""")
        (self.adapters / "beir_ir_adapter.py").write_text(
            'import os\nprint(os.environ.get("RESULT", ""))\n')

    def stub(self, name, body):
        path = self.root / name
        path.write_text("#!/bin/sh\n" + body + "\n")
        path.chmod(0o755)

    def gather(self, engine, ok=False, **env):
        result = subprocess.run(["bash", self.script, "--run", "--only", engine],
                                env={**self.env, **env}, capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, ok, result.stderr)
        paths = list(self.out.glob("*.json"))
        self.assertEqual(len(paths), int(ok))
        if ok:
            return json.loads(paths[0].read_text())

    def test_empty_shapes(self):
        for engine in ("pyshacl", "rdf-validate-shacl"):
            with self.subTest(engine=engine):
                self.gather(engine)

    def test_quoted_workload(self):
        (self.shapes / 'a "shape".ttl').touch()
        doc = self.gather("rdf-validate-shacl", ok=True)
        self.assertEqual(doc["suite"], 'shacl-validate-bench-a "shape"')
        self.assertEqual(doc["result"]["workload"], 'a "shape"')

    def test_unsupported_recipe(self):
        (self.shapes / "a.ttl").touch()
        for engine in ("absent", "comunica", "rdflib", "pyshacl,absent"):
            with self.subTest(engine=engine):
                self.gather(engine, RESULT=f"{engine}\trecall_at_100\t1\n{engine}\tndcg_at_10\t2")

    def test_deficits(self):
        recall = "lucene-anserini\trecall_at_5\t0"
        ndcg = "lucene-anserini\tndcg_at_10\t2"
        for result in ("", recall, recall + "\n" + recall, recall + "\nother\tndcg_at_10\t1"):
            with self.subTest(result=result):
                self.gather("lucene-anserini", RESULT=result, BEIR_K="5")
        doc = self.gather("lucene-anserini", RESULT=recall + "\n" + ndcg, BEIR_K="5", ok=True)
        self.assertEqual(doc["result"]["deficits_milli"], {"recall_at_5": 0, "ndcg_at_10": 2})

    def test_compare_error(self):
        self.stub("docker", "echo digest")
        path = self.root / "bench/qlever-olympics/compare.py"
        path.parent.mkdir()
        path.write_text('print("partial")\nraise SystemExit(1)\n')
        self.gather("qlever", SPARQ_CLI=self.root / "docker")


if __name__ == "__main__":
    unittest.main()
