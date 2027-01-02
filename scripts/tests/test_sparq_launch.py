"""Exercise binary selection without executing a real build."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "sparq-launch.sh"


class Launch(unittest.TestCase):
    def test_compatible_fallbacks(self):
        with tempfile.TemporaryDirectory() as tmp:
            for binary, body in {
                "uname": 'if [ "$1" = -m ]; then echo "$ARCH"; else echo Linux; fi',
                "grep": '[ -n "$FLAGS" ] && echo "flags: $FLAGS"',
                "sparq-cli-x64-v3": 'echo "v3 $1"',
                "sparq-cli-x64-baseline": 'echo "base $1"',
            }.items():
                path = Path(tmp, binary)
                path.write_text("#!/bin/sh\n" + body + "\n")
                path.chmod(0o755)
            for arch, flags, want in [
                ("x86_64", "sse4_2 popcnt", "base"),
                ("x86_64", "", "base"),
                ("x86_64", "avx512f avx512bw avx512vl avx512dq avx512cd avx2 bmi2 fma movbe", "v3"),
                ("arm64", "", None),
            ]:
                with self.subTest(arch=arch, flags=flags):
                    env = dict(os.environ, PATH=tmp + ":" + os.environ["PATH"],
                               SPARQ_DIST=tmp, ARCH=arch, FLAGS=flags)
                    proc = subprocess.run(["bash", SCRIPT, "a b"], cwd=tmp, env=env,
                                          text=True, capture_output=True)
                    if want:
                        self.assertEqual(proc.returncode, 0, proc.stderr)
                        self.assertEqual(proc.stdout, want + " a b\n")
                    else:
                        self.assertNotEqual(proc.returncode, 0)
                        self.assertIn("no usable binary", proc.stderr)


if __name__ == "__main__":
    unittest.main()
