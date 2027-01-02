"""Check the published assertions and Turtle escaping."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPT = Path(__file__).resolve().parents[1] / "earl-report.py"


class EarlReportTest(unittest.TestCase):
    def report(self, *inputs, subject="urn:project"):
        with tempfile.TemporaryDirectory(prefix="report files ") as d:
            paths = []
            for i, text in enumerate(inputs):
                path = Path(d) / f"input {i}"
                path.write_text(text, encoding="utf-8")
                paths.append(path)
            out = Path(d) / "result.ttl"
            proc = subprocess.run(
                [sys.executable, SCRIPT, *paths, "--map", "test-=urn:test:",
                 "--name", 'a"b', "--revision", "rev", "--subject", subject,
                 "--description", "one\rtwo\nthree", "--output", out],
                capture_output=True, text=True)
            return proc, out.read_text() if out.exists() else ""

    def test_escape_and_deduplicate(self):
        proc, ttl = self.report("test-a\tpassed\n", "test-a\tpassed\ntest-b\tfailed\n")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(ttl.count("a earl:Assertion"), 2)
        self.assertIn("earl:test <urn:test:b>", ttl)
        self.assertEqual(ttl.count("earl:outcome earl:failed"), 1)
        self.assertIn(r'one\rtwo\nthree', ttl)

    def test_invalid_iri(self):
        for subject in ("urn:a\tb", "urn:a\x1fb"):
            with self.subTest(subject=subject):
                self.assertNotEqual(self.report("test-a\tpassed\n", subject=subject)[0].returncode, 0)

    def test_missing_or_conflicting_results(self):
        for extra in ("\n", "test-b\tpass", "test-a\tfailed", "other\tpassed"):
            with self.subTest(extra=extra):
                proc, ttl = self.report("test-a\tpassed\n", extra)
                self.assertNotEqual(proc.returncode, 0)
                self.assertEqual(ttl, "")


if __name__ == "__main__":
    unittest.main()
