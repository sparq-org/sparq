"""Only the current build can identify the test image."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "introspect-wasm-size.sh"


class Image(unittest.TestCase):
    def test_measure_current_artifact_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            deps = root / "target/wasm32-unknown-unknown/release/deps"
            deps.mkdir(parents=True)
            (deps / "wasm-old.wasm").write_bytes(b"old image")
            current = root / "custom dir/wasm-new.wasm"
            current.parent.mkdir()
            current.write_bytes(b"new")
            for name, body in (("rustup", "echo wasm32-unknown-unknown"), ("cargo", 'printf "%s" "$MESSAGES"')):
                exe = root / name
                exe.write_text("#!/bin/sh\n" + body + "\n")
                exe.chmod(0o755)
            artifact = {"reason": "compiler-artifact", "target": {"kind": ["test"], "name": "wasm",
                        "src_path": str(root / "crates/sparq-introspect/tests/wasm.rs")},
                        "executable": str(current), "filenames": [str(current)]}
            for messages, want in [(json.dumps(artifact), "3 bytes"), ("", "no .wasm")]:
                with self.subTest(messages=messages):
                    proc = subprocess.run(["bash", SCRIPT], cwd=root, text=True, capture_output=True,
                                          env=dict(os.environ, PATH=tmp + ":" + os.environ["PATH"],
                                                   MESSAGES=messages))
                    self.assertEqual(proc.returncode, 0, proc.stderr)
                    self.assertIn(want, proc.stdout)
                    self.assertNotIn("wasm-old", proc.stdout)


if __name__ == "__main__":
    unittest.main()
