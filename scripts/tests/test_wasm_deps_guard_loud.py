"""wasm-deps-guard.sh must fail LOUD when `cargo tree` fails (#6093).

A stub `cargo` on PATH stands in for the real one so the test is hermetic.
"""
import os
import pathlib
import stat
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
GUARD = ROOT / "scripts" / "wasm-deps-guard.sh"


def _run_with_stub_cargo(body: str) -> subprocess.CompletedProcess:
    with tempfile.TemporaryDirectory() as d:
        stub = pathlib.Path(d) / "cargo"
        stub.write_text("#!/bin/sh\n" + body)
        stub.chmod(stub.stat().st_mode | stat.S_IEXEC)
        env = dict(os.environ, PATH=f"{d}{os.pathsep}{os.environ.get('PATH', '')}")
        return subprocess.run(
            ["bash", str(GUARD)], cwd=ROOT, env=env, capture_output=True, text=True
        )


class WasmDepsGuardLoud(unittest.TestCase):
    def test_cargo_tree_failure_is_reported(self):
        r = _run_with_stub_cargo(
            'echo "error: failed to load manifest" >&2\n'
            'awk \'BEGIN { for (i = 0; i < 32768; ++i) print "more detail" }\' >&2\n'
            'exit 101\n'
        )
        self.assertEqual(r.returncode, 1)
        self.assertIn("::error::cargo tree failed for sparq-wasm", r.stdout)
        self.assertIn("failed to load manifest", r.stdout)
        self.assertEqual(r.stdout.splitlines().count("  cargo tree: more detail"), 19)

    def test_clean_graph_passes(self):
        r = _run_with_stub_cargo('echo "sparq-wasm v0.1.0"\necho "└── serde v1.0.0"\n')
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("wasm-deps-guard: OK", r.stdout)

    def test_forbidden_crate_still_flagged(self):
        r = _run_with_stub_cargo('echo "sparq-wasm v0.1.0"\necho "└── rayon v1.10.0"\n')
        self.assertEqual(r.returncode, 1)
        self.assertIn("::error::forbidden crate 'rayon'", r.stdout)

    def test_the_features_of_the_npm_package_are_scanned(self):
        r = _run_with_stub_cargo(
            'case "$3 $4 $5," in "sparq-wasm --features "*shacl,*regex,*)\n'
            '  echo "└── aho-corasick v1.1.4";;\n'
            'esac\n'
        )
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertEqual(r.stdout.count("::error::"), 1)
        self.assertIn("::error::forbidden crate 'aho-corasick' is in the sparq-wasm --features ", r.stdout)

    def test_long_tree_rejects_a_match_and_finishes_the_report(self):
        # Both the first match and the diagnostic limit come before the end of the tree.
        r = _run_with_stub_cargo(
            'if [ "$3 $4" = "sparq-wasm --target" ]; then\n'
            '  awk \'BEGIN { for (i = 0; i < 32768; ++i) print "    rayon v1" }\'\n'
            'fi\n'
        )
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn("::error::forbidden crate 'rayon' is in the sparq-wasm ", r.stdout)
        self.assertEqual(r.stdout.splitlines().count("    rayon v1"), 3)
        self.assertIn("wasm-deps-guard: FAILED", r.stdout)


if __name__ == "__main__":
    unittest.main()
