"""Run just the embedded result readers on temporary inputs."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1]


def reader(script, name):
    source = (SCRIPTS / script).read_text()
    return source.split(f"<<'{name}'", 1)[1].split("\n", 1)[1].split(f"\n{name}\n", 1)[0]


class Results(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="test results ")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def test_oxigraph(self):
        program = reader("gather-ec2-sparql.sh", "PYOXI")
        (self.root / "q.rq").touch()
        oxi = self.root / "fixture"
        oxi.write_text('#!/bin/sh\nhead -1 replies\nsed -i 1d replies\n')
        oxi.chmod(0o755)
        empty = '{"results":{"bindings":[]}}'
        for a, b, want in ((empty, empty, "0"), ("{}", "{}", "ERROR"),
                           ('{"boolean":"false"}', '{"boolean":"false"}', "ERROR"),
                           (empty, '{"results":{"bindings":[{}]}}', "ERROR")):
            with self.subTest(a=a, b=b):
                (self.root / "replies").write_text(f"{a}\n{b}\n")
                result = subprocess.check_output([sys.executable, "-c", program], cwd=self.root,
                    env=dict(os.environ, OXI_BIN=oxi, OXI_STORE=".", ITERS="2", QTO="1",
                             QDIR=".", PYTHONPATH=SCRIPTS / "bench-adapters"), text=True)
                self.assertEqual(result.split("\t")[1], want)

    def test_verdict(self):
        program = reader("gather-ec2-q08-virtuoso.sh", "PYTIME").replace("/tmp/", "")
        oracle = self.root / "bench/sp2b/expected-rows.tsv"
        oracle.parent.mkdir(parents=True)
        oracle.write_text("# counts\nq08\t358\nq12b\t1\n")
        (self.root / "virtuoso.tsv").write_text("q08\t358\t2\n")
        for us, status, scale, want in [
                ("1", "ok", "250000", "AHEAD 2.0x"), ("4", "ok", "250000", "BEHIND 2.0x"),
                ("2", "ok", "250000", "TIE"), ("nan", "ok", "250000", "timing-unavailable"),
                ("-1", "ok", "250000", "timing-unavailable"), ("0", "ok", "250000", "timing-unavailable"),
                ("1", "failed", "250000", "NOT-COMPARABLE"), ("1", "ok", "20", "NOT-COMPARABLE")]:
            with self.subTest(us=us, status=status, scale=scale):
                (self.root / "sparq.tsv").write_text(f"q08\t358\t{us}\n")
                result = subprocess.check_output([sys.executable, "-c", program], cwd=self.root,
                    env=dict(os.environ, SPARQ_STATUS="ok", VIRT_STATUS=status, SP2B_TRIPLES=scale,
                             ITERS="2"), text=True)
                self.assertIn(want, next(x for x in result.splitlines() if x.startswith("q08")))
        oracle.write_text("q08\t1\n")
        result = subprocess.check_output([sys.executable, "-c", program], cwd=self.root,
            env=dict(os.environ, SPARQ_STATUS="ok", VIRT_STATUS="ok", SP2B_TRIPLES="250000",
                     ITERS="2"), text=True)
        self.assertIn("SPARQ-WRONG(got=358,exp=1)", result)
        self.assertIn("min-of-2", result)


if __name__ == "__main__":
    unittest.main()
