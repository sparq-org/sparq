"""Check the inverse dependency tree with a local stand-in."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "fedclient-boundary-guard.sh"


class Boundary(unittest.TestCase):
    def test_requires_success_and_a_complete_tree(self):
        with tempfile.TemporaryDirectory() as tmp:
            cargo = Path(tmp, "cargo")
            cargo.write_text('#!/bin/sh\necho "$TREE"\nexit "$STATUS"\n')
            cargo.chmod(0o755)
            root = "sparq-fedclient v1"
            for tree, status, ok in [
                (root + "\n└── sparq-engine-extra v1", 0, True),
                (root + " (/tmp/sparq-core copy/client)", 0, True),
                (root, 1, False),
                ("other v1", 0, False),
                ("", 0, False),
                (root + "\nsparq-core v1", 0, False),
                (root + "\n└── sparq-engine v1", 0, False),
            ]:
                with self.subTest(tree=tree, status=status):
                    proc = subprocess.run(["bash", SCRIPT], cwd=tmp, capture_output=True,
                                          env=dict(os.environ, PATH=tmp + ":" + os.environ["PATH"],
                                                   TREE=tree, STATUS=str(status)))
                    self.assertEqual(proc.returncode == 0, ok, proc.stdout)


if __name__ == "__main__":
    unittest.main()
