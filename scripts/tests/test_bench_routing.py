"""Exercise the actual routing wrapper with small, replaceable Cargo artifacts."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


WRAPPER = Path(__file__).resolve().parents[2] / "proof-methods/bench-routing.sh"
RESULT = "SPARQ-BENCH-RESULT "
DONE = "SPARQ-BENCH-DONE "


def executable(path, body):
    path.write_text("#!/usr/bin/env bash\nset -eu\n" + body)
    path.chmod(0o755)


class RoutingWrapper(unittest.TestCase):
    def invoke(self, backend, rows, *, swap="", status=0, success=False):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            examples = root / "target/release/examples"
            examples.mkdir(parents=True)
            executable(root / "cargo", 'echo "$@" >> "$TMPDIR/builds"\n')
            executable(examples / "measure_routing_native", """
echo 'SPARQ-BENCH-RESULT {"method_name":"tee-native"}'
""")
            executable(examples / "measure_routing", """
if [[ $2 == exact-g16 ]]; then
  echo "${EXACT_PROVER-unset}" > "$TMPDIR/selection"
  echo "$0" > "$TMPDIR/executable"
  cat "$TMPDIR/rows"
  exit "$STATUS"
fi
echo 'SPARQ-BENCH-RESULT {"method_name":"full"}'
case $SWAP in
  shared) mv "$TMPDIR/replacement" "$CARGO_TARGET_DIR/release/examples/measure_routing" ;;
  private) mv "$TMPDIR/replacement" "$0" ;;
esac
""")
            # A previous driver can ignore EXACT_PROVER and replay plausible rows.
            executable(root / "replacement", 'cat "$TMPDIR/rows"\n')
            stream = [RESULT + json.dumps(row) for row in rows]
            (root / "rows").write_text("".join(line + "\n" for line in stream))
            env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"],
                       TMPDIR=tmp, CARGO_TARGET_DIR=str(root / "target"),
                       SKIP_CIRCUIT="1", SWAP=swap, STATUS=str(status))
            env.pop("EXACT_PROVER", None)
            if backend:
                env["EXACT_PROVER"] = backend
            p = subprocess.run([WRAPPER, "1", "1"], env=env, capture_output=True,
                               text=True, timeout=15)
            self.assertEqual(p.returncode, 0 if success else 1, (p.stdout, p.stderr))
            builds = (root / "builds").read_text().splitlines()
            self.assertEqual("--no-default-features" in builds[1], backend == "arkworks")
            lines = p.stdout.splitlines()
            self.assertEqual(sum(line.startswith(DONE) for line in lines), 1)
            done = json.loads(lines[-1].removeprefix(DONE))
            self.assertEqual(done["status"], "ok" if success else "error")
            if not success:
                self.assertEqual(done["step"], "exact-g16")
            self.assertEqual(list(examples.glob(".routing.*")), [])
            selection = root / "selection"
            if swap:
                self.assertFalse(selection.exists())
                self.assertIn("driver changed", Path(done["log"]).read_text())
            else:
                self.assertEqual(selection.read_text().strip(), backend or "portable")
                self.assertNotEqual((root / "executable").read_text().strip(),
                                    str(examples / "measure_routing"))
            return lines[2:-1]

    @staticmethod
    def answer(label):
        return dict(method_name="exact-g16", api="answers", admitted=True,
                    prover=label, draft={"prover": label})

    def test_propagate_default_and_explicit_choices(self):
        for backend in (None, "arkworks", "portable"):
            label = backend or "portable"
            rows = [self.answer(label),
                    dict(method_name="exact-g16", api="answers", admitted=False, prover=label),
                    dict(method_name="exact-g16-linkable-ed25519", api="draft",
                         admitted=True, prover=label)]
            self.assertEqual(self.invoke(backend, rows, success=True),
                             [RESULT + json.dumps(row) for row in rows])

    def test_reject_replacement_even_if_it_reports_the_requested_backend(self):
        for backend, other in (("portable", "arkworks"), ("arkworks", "portable")):
            for label in (backend, other):
                for swap in ("shared", "private"):
                    with self.subTest(backend=backend, label=label, swap=swap):
                        self.assertEqual(self.invoke(backend, [self.answer(label)], swap=swap), [])

    def test_check_every_row_before_forwarding(self):
        for backend, other in (("portable", "arkworks"), ("arkworks", "portable")):
            good = self.answer(backend)
            no_label = good.copy()
            del no_label["prover"]
            no_draft = good.copy()
            del no_draft["draft"]
            for bad in (self.answer(other), no_label, no_draft, dict(good, draft={}),
                        dict(good, draft={"prover": other}),
                        dict(no_draft, admitted=False, prover=other),
                        dict(method_name="exact-g16-linkable-mldsa44", api="draft",
                             admitted=True, prover=other)):
                with self.subTest(backend=backend, bad=bad):
                    self.assertEqual(self.invoke(backend, [good, bad, good]),
                                     [RESULT + json.dumps(good)])

    def test_require_results_and_successful_exit(self):
        self.assertEqual(self.invoke(None, []), [])
        self.invoke(None, [self.answer("portable")], status=1)


if __name__ == "__main__":
    unittest.main()
