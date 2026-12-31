"""The snapshot distinguishes unavailable data from empty lists."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


class Context(unittest.TestCase):
    def test_failed_queries_do_not_supply_counts_or_tasks(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".beads").mkdir()
            (root / "scripts").mkdir()
            script = root / "scripts/bd-session-context.sh"
            shutil.copyfile(Path(__file__).resolve().parents[1] / script.name, script)
            bd = root / "bd"
            bd.write_text("""#!/bin/sh
case "$1" in
    count) echo 13 ;;
    ready) seq 30 ;;
esac
exit "$STATUS"
""")
            bd.chmod(0o755)
            for status in ("0", "1"):
                with self.subTest(status=status):
                    out = subprocess.check_output(["bash", script], cwd=script.parent,
                                                  env=dict(os.environ, STATUS=status,
                                                           PATH=tmp + ":" + os.environ["PATH"]))
                    ctx = json.loads(out)["hookSpecificOutput"]["additionalContext"]
                    if status == "0":
                        self.assertIn("13 open beads", ctx)
                        self.assertIn("\n25\n", ctx)
                        self.assertNotIn("\n26\n", ctx)
                    else:
                        self.assertIn("? open beads", ctx)
                        self.assertNotIn("\n25\n", ctx)
                        self.assertNotIn("no unblocked beads", ctx)


if __name__ == "__main__":
    unittest.main()
