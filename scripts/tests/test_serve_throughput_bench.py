"""Check argument forwarding without building the harness."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class Throughput(unittest.TestCase):
    def test_arguments(self):
        script = Path(__file__).resolve().parents[1] / "serve-throughput-bench.sh"
        with tempfile.TemporaryDirectory() as tmp:
            cargo = Path(tmp, "cargo")
            cargo.write_text('#!/bin/sh\nif [ "$1" = run ]; then printf "%s\\n" "$@"; fi\n')
            cargo.chmod(0o755)
            args = ["--json", "a path", "--duration", "1", "--", "--label", ""]
            output = subprocess.check_output(["bash", script, *args], text=True,
                                             env={"PATH": f"{tmp}:{os.environ['PATH']}"})
            self.assertEqual(output.splitlines()[6:], args[:4] + args[5:])


if __name__ == "__main__":
    unittest.main()
