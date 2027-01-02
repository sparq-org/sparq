"""Exercise the advisory summary with small local reports."""
import json
from pathlib import Path
import subprocess
import tempfile
import unittest


class Summary(unittest.TestCase):
    def test_missing_malformed_empty_and_populated_reports(self):
        script = Path(__file__).resolve().parents[1] / "jscpd-summary.mjs"
        with tempfile.TemporaryDirectory() as tmp:
            report = Path(tmp, "target/jscpd/jscpd-report.json")
            report.parent.mkdir(parents=True)
            point = {"name": "a.md", "start": 1}
            clone = {"format": "rust", "lines": 3, "firstFile": point, "secondFile": point}
            data = {"statistics": {"total": {"sources": 2}},
                    "duplicates": [clone, {"format": "markdown"}]}
            for content, expected in [(None, "NO REPORT PRODUCED"), ("{", "unreadable"),
                                      ("{}", "Nothing was analysed"),
                                      (json.dumps(data), "1 fenced-code clone(s), 1 prose-class")]:
                with self.subTest(content=content):
                    if content is not None:
                        report.write_text(content)
                    out = subprocess.check_output(["node", script], cwd=tmp, text=True)
                    self.assertIn(expected, out)


if __name__ == "__main__":
    unittest.main()
