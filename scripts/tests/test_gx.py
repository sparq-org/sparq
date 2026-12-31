"""Check the Graphalytics gate with small files and a fake runner."""

import contextlib
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parents[2] / "bench/graphalytics"
sys.path.insert(0, str(HERE))
import gx


class GateTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="gx data ")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def validate(self, reference, actual, epsilon="0"):
        ref, out = self.root / "ref", self.root / "out"
        ref.write_text(reference)
        out.write_text(actual)
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            try:
                return gx.main(["validate", "--algo", "pr", "--reference", str(ref),
                                "--actual", str(out), "--epsilon", epsilon])
            except SystemExit as err:
                return err.code

    def test_bad_evidence(self):
        for ref, actual, eps in (("", "", "0"), ("1 1", "1 1 junk", "0"),
                                 ("1 1", "1 2", "nan"), ("1 1", "1 2", "inf"),
                                 ("1 1", "1 1\n2 0", "0"), ("1 nan", "1 1", "0")):
            with self.subTest(ref=ref, actual=actual, eps=eps):
                self.assertNotEqual(self.validate(ref, actual, eps), 0)

    def test_incomplete_dataset(self):
        (self.root / "g.properties").write_text(
            "graph.g.directed=false\ngraph.g.number-of-vertices=2\ngraph.g.number-of-edges=1\n")
        (self.root / "g.v").write_text("1\n2\n")
        (self.root / "g.e").write_text("1 2\n")
        self.assertEqual(gx.load_graph(self.root)[2], {1: [2], 2: [1]})
        for vertices, edges in (("1\n", "1 1\n"), ("1\n1\n", "1 1\n"),
                                ("1\n2\n", "1 2\n1\n"), ("1\n2\n", "")):
            with self.subTest(vertices=vertices, edges=edges), contextlib.redirect_stderr(io.StringIO()):
                (self.root / "g.v").write_text(vertices)
                (self.root / "g.e").write_text(edges)
                with self.assertRaises(SystemExit):
                    gx.load_graph(self.root)

    def test_floor(self):
        self.assertEqual(self.validate("1 0", "1 1e-12"), 0)
        self.assertNotEqual(self.validate("1 0", "1 2e-12"), 0)

    def test_reference_required(self):
        data = self.root / "graph"
        data.mkdir()
        (data / "g.v").write_text("1\n")
        (data / "g.e").write_text("")
        props = data / "g.properties"
        ref = data / "g-PR"
        runner = self.root / "fake runner"
        runner.write_text("""#!/bin/bash
while [ "$1" != --out ]; do shift || exit 1; done
echo '1 1' > "$2"
echo 'metric_us algo=9'
""")
        runner.chmod(0o700)
        for shipped, params in ((False, False), (True, False), (True, True)):
            with self.subTest(shipped=shipped, params=params):
                if shipped:
                    ref.write_text("1 1\n")
                props.write_text("graph.g.pr.num-iterations=1\ngraph.g.pr.damping-factor=0.85\n"
                                 if params else "")
                proc = subprocess.run(
                    ["bash", HERE / "run.sh", "--smoke"], capture_output=True, text=True,
                    env=dict(os.environ, GX_DATA_DIR=str(self.root), GX_DATASET="graph",
                             GX_ALGOS_BIN=str(runner), GX_ALGOS="pr", GX_SKIP_ORACLE_CROSSCHECK="0",
                             CARGO="false"))
                self.assertEqual(proc.returncode, 0 if params else 1, proc.stderr)
                self.assertEqual("metric_us algo=9" in proc.stdout, params)


if __name__ == "__main__":
    unittest.main()
