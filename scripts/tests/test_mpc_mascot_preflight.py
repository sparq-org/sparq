"""Local CLI contracts. Fixtures stand in for file layout, never for MPC."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "mpc_mascot_preflight.py"


class MascotPreflight(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name) / "external checkout"
        self.root.mkdir()
        self.party = self.root / "mascot-party.x"

    def compiler(self, script):
        (self.root / "Compiler").mkdir()
        (self.root / "Compiler/compilerLib.py").touch()
        (self.root / "compile.py").write_text(script, encoding="ascii")

    def probe(self, expected_exit, *options):
        result = subprocess.run(
            [sys.executable, str(SCRIPT), self.root.name, *options],
            cwd=self.root.parent,
            capture_output=True,
            text=True,
            timeout=15,
        )
        self.assertEqual(result.returncode, expected_exit, result.stderr)
        report = json.loads(result.stdout)
        self.assertIs(report["sparq_execution_supported"], False)
        return report

    def test_no_checkout_tools(self):
        report = self.probe(1, "--compile-sum")
        self.assertFalse(report["compiler_files_present"])
        self.assertFalse(report["mascot_executable_present"])
        self.assertEqual(report["sum"], "compiler_missing")

    @unittest.skipIf(sys.platform == "win32", "POSIX executable permissions")
    def test_inventory_only(self):
        marker = self.root / "started"
        self.compiler("from pathlib import Path\nPath(__file__).with_name('started').touch()")
        self.party.write_text('#!/bin/sh\ntouch "$(dirname "$0")/started"\n')
        self.assertFalse(self.probe(1)["mascot_executable_present"])
        self.party.chmod(0o700)
        self.assertEqual(self.probe(0)["sum"], "not_requested")
        self.assertFalse(marker.exists())

    def test_compilation_independent_of_party(self):
        self.compiler("""
import sys
from pathlib import Path
source = Path(sys.argv[-1])
assert source.parent.parent == Path.cwd() / 'Programs'
assert sys.argv[1:3] == ['-F', '64']
assert source.read_text().count('get_input_from(') == 2
Path('Programs/Schedules/sparq_sum.sch').write_text('fixture')
Path('Programs/Bytecode/sparq_sum-0.bc').write_bytes(b'fixture')
""")
        self.assertEqual(self.probe(1, "--compile-sum")["sum"], "compiled")
        self.party.touch()
        self.party.chmod(0o700)
        self.assertEqual(self.probe(0, "--compile-sum")["sum"], "compiled")
        self.assertFalse((self.root / "Programs").exists())

    def test_incomplete_output(self):
        self.compiler("""
from pathlib import Path
Path('Programs/Schedules/sparq_sum.sch').write_text('fixture')
Path('Programs/Bytecode/sparq_sum-0.bc').touch()
""")
        self.assertEqual(self.probe(1, "--compile-sum")["sum"], "missing_output")

    def test_compiler_error(self):
        self.compiler("raise SystemExit(1)")
        self.assertEqual(self.probe(1, "--compile-sum")["sum"], "failed")


if __name__ == "__main__":
    unittest.main()
