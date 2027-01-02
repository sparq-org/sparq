"""Test console output using only the local envelope function."""

from pathlib import Path
import subprocess
import tempfile
import unittest


class Console(unittest.TestCase):
    def test_envelopes(self):
        script = Path(__file__).resolve().parents[1] / "bench/multi-axis-box.sh"
        function = script.read_text().split("emit_envelopes()", 1)[1].split("\n}", 1)[0]
        command = ('con() { echo "$1"; }\nCONSOLE_CAP_B=128\nemit_envelopes()' +
                   function + '\n}\nemit_envelopes fts "$1"')
        for data, valid in ((None, False), ("", False), ("{", False), ("{}", False),
                            ('{"suite":"fts"}', True), ('{"suite":"fts"}\n{}', False)):
            with self.subTest(data=data), tempfile.TemporaryDirectory(prefix="axis files ") as tmp:
                if data is not None:
                    Path(tmp, "fixture.json").write_text(data)
                result = subprocess.run(["bash", "-c", command, "test", tmp],
                                        capture_output=True, text=True)
                self.assertEqual(result.returncode == 0, valid)
                if valid:
                    self.assertIn(data, result.stdout)


if __name__ == "__main__":
    unittest.main()
