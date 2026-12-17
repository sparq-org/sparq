"""Exercise the routing wrapper with replaceable Cargo artifacts."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


WRAPPER = Path(__file__).resolve().parents[2] / "proof-methods/bench-routing.sh"
RESULT = "SPARQ-BENCH-RESULT "
DONE = "SPARQ-BENCH-DONE "

# Bake the compile-time stamp into the fake driver. The unqualified host
# paths contain plausible stale examples when Cargo targets a triple.
CARGO = r'''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

args = sys.argv[1:]
root = Path(os.environ["TMPDIR"])
with (root / "builds").open("a") as log:
    print(json.dumps(args), file=log)
assert "--message-format=json-render-diagnostics" in args
name = args[args.index("--example") + 1]
package = args[args.index("-p") + 1]
manifest = Path(args[args.index("--manifest-path") + 1]).parent
directory = {"sparq-vcq-tee": "tee", "sparq-zk-answers": "answers"}[package]
stamp = os.environ["SPARQ_ROUTING_BUILD_ID"]
target = Path(os.environ["CARGO_TARGET_DIR"])
def generate(folder, tag):
    path = folder / "release/examples" / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text((root / name).read_text().replace("@ID@", tag))
    path.chmod(0o755)
    return str(path)
generate(target, "stale")
mode = os.environ["ARTIFACT"] if directory == "answers" else ""
exe = generate(target / os.environ["CARGO_BUILD_TARGET"], "foreign" if mode == "foreign" else stamp)
event = dict(reason="compiler-artifact", package_id=package, executable=exe,
             manifest_path=str(manifest / directory / "Cargo.toml"),
             target=dict(kind=["example"], name=name))
print(json.dumps(dict(event, target=dict(kind=["bin"], name=name))))
if mode == "wrong-package":
    event["manifest_path"] = str(manifest / "other/Cargo.toml")
if mode == "missing":
    event["executable"] = None
print(json.dumps(event))
if mode == "duplicate":
    print(json.dumps(event))
if mode == "failed":
    sys.exit(1)
'''

ANSWERS = r'''#!/usr/bin/env bash
set -eu
[[ $SPARQ_ROUTING_FRAMED == 1 ]]
if [[ $2 == exact-g16 ]]; then
  echo "${EXACT_PROVER-unset}" > "$TMPDIR/selection"
  echo "$0" > "$TMPDIR/executable"
  tag=@ID@
  while read -r row; do
    printf 'SPARQ-BENCH-RESULT %s %s\n' "$tag" "$row"
    if [[ $ARTIFACT == mixed ]]; then tag=other; fi
  done < "$TMPDIR/rows"
  exit "$STATUS"
fi
echo "SPARQ-BENCH-RESULT @ID@ $DISCLOSURE"
case $SWAP in
  shared) mv "$TMPDIR/replacement" "$CARGO_TARGET_DIR/$CARGO_BUILD_TARGET/release/examples/measure_routing" ;;
  private) mv "$TMPDIR/replacement" "$0" ;;
esac
'''


class RoutingWrapper(unittest.TestCase):
    def invoke(self, backend, rows, *, swap="", status=0, failure=None, artifact="",
               disclosure="full", queries="age"):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "cargo").write_text(CARGO)
            (root / "cargo").chmod(0o755)
            (root / "measure_routing_native").write_text("""#!/usr/bin/env bash
[[ $SPARQ_ROUTING_FRAMED == 1 ]] || exit 1
echo 'SPARQ-BENCH-RESULT @ID@ {"method_name":"tee-native"}'
""")
            (root / "measure_routing").write_text(ANSWERS)
            (root / "replacement").write_text(ANSWERS.replace("@ID@", "other"))
            (root / "replacement").chmod(0o755)
            stream = [json.dumps(row) for row in rows]
            (root / "rows").write_text("".join(line + "\n" for line in stream))
            env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"],
                       TMPDIR=tmp, CARGO_TARGET_DIR=str(root / "target"),
                       CARGO_BUILD_TARGET="x86_64-unknown-linux-gnu", ARTIFACT=artifact,
                       DISCLOSURE=json.dumps({"method_name": disclosure}),
                       SKIP_CIRCUIT="1", SWAP=swap, STATUS=str(status), ROUTING_QUERIES=queries)
            env.pop("EXACT_PROVER", None)
            if backend is not None:
                env["EXACT_PROVER"] = backend
            p = subprocess.run([WRAPPER, "1", "1"], env=env, capture_output=True,
                               text=True, timeout=30)
            self.assertEqual(p.returncode, 1 if failure else 0, (p.stdout, p.stderr))
            builds = [json.loads(line) for line in (root / "builds").read_text().splitlines()]
            self.assertEqual("--no-default-features" in builds[1], backend == "arkworks")
            lines = p.stdout.splitlines()
            self.assertEqual(sum(line.startswith(DONE) for line in lines), 1)
            done = json.loads(lines[-1].removeprefix(DONE))
            self.assertEqual(done["status"], "error" if failure else "ok")
            self.assertEqual(done.get("step"), failure)
            self.assertEqual(list(root.rglob(".routing.*")), [])
            selection = root / "selection"
            if swap or failure in ("build-answers", "disclosure-zkrdf") or artifact == "foreign":
                self.assertFalse(selection.exists())
            else:
                self.assertEqual(selection.read_text().strip(), backend or "portable")
                path = Path((root / "executable").read_text().strip())
                self.assertTrue(path.parent.name.startswith(".routing."))
            if swap:
                self.assertIn("driver changed", Path(done["log"]).read_text())
            if artifact in ("foreign", "mixed"):
                self.assertIn("another build", Path(done["log"]).read_text())
            # Never publish a partial or invalid step.
            earlier = {"build-answers": 0, "disclosure-zkrdf": 1}.get(failure, 2)
            forwarded = lines[earlier:-1]
            self.assertEqual(forwarded, [] if failure else [RESULT + s for s in stream])
            self.assertEqual(len(lines), 1 + earlier + len(forwarded))

    @staticmethod
    def answer(label):
        return dict(query="age", method_name="exact-g16", api="answers", admitted=True,
                    prover=label, draft={"prover": label})

    def test_default_is_explicit_in_driver_environment(self):
        self.invoke(None, [self.answer("portable")])

    def test_forward_explicit_prover_to_the_selected_cargo_executable(self):
        for label in ("arkworks", "portable"):
            self.invoke(label, [self.answer(label)])

    def test_cargo_must_report_a_single_successful_matching_example(self):
        for mode in ("missing", "duplicate", "wrong-package", "failed"):
            with self.subTest(mode=mode):
                self.invoke(None, [], artifact=mode, failure="build-answers")

    def test_same_backend_substituted_before_first_hash(self):
        for label in ("portable", "arkworks"):
            self.invoke(label, [self.answer(label)], artifact="foreign", failure="disclosure-zkrdf")

    def test_check_build_identity_after_the_primary_result(self):
        extra = dict(method_name="exact-g16-linkable-ed25519", api="draft", query="age",
                     admitted=True, prover="portable")
        self.invoke(None, [self.answer("portable"), extra], artifact="mixed", failure="exact-g16")

    def test_reject_replacement_even_if_it_reports_the_requested_backend(self):
        for backend, other in (("portable", "arkworks"), ("arkworks", "portable")):
            for label in (backend, other):
                for swap in ("shared", "private"):
                    with self.subTest(backend=backend, label=label, swap=swap):
                        self.invoke(backend, [self.answer(label)], swap=swap, failure="exact-g16")

    def test_methods_must_match_the_step(self):
        good = self.answer("portable")
        self.invoke(None, [good], disclosure="exact-g16", failure="disclosure-zkrdf")
        for method in ("full", "exact-g16-old"):
            extra = dict(method_name=method, query="age", api="draft", admitted=True, prover="portable")
            self.invoke(None, [good, extra], failure="exact-g16")

    def test_one_primary_per_selected_query(self):
        for label in ("portable", "arkworks"):
            age = self.answer(label)
            linked = [dict(method_name="exact-g16-linkable-" + suite, api="draft",
                           query="age", admitted=True, prover=label)
                      for suite in ("ed25519", "mldsa44")]
            self.invoke(label, linked, failure="exact-g16")
            self.invoke(label, [age, age], failure="exact-g16")
            self.invoke(label, [dict(age, api="draft")], failure="exact-g16")
            self.invoke(label, [dict(age, admitted=False)], failure="exact-g16")
            self.invoke(label, [age], queries="age,flag", failure="exact-g16")
            self.invoke(label, [age], queries="", failure="exact-g16")
            refusal = dict(method_name="exact-g16", query="flag", api="answers",
                           admitted=False, prover=label)
            draft = dict(method_name="exact-g16", query="payment-bag", api="draft",
                         admitted=True, prover=label)
            self.invoke(label, [age, draft], failure="exact-g16")
            self.invoke(label, [draft], queries="payment-bag")
            self.invoke(label, [*linked, draft, age, refusal], queries="age, flag,payment-bag")

    def test_check_every_row_before_forwarding(self):
        for backend, other in (("portable", "arkworks"), ("arkworks", "portable")):
            good = self.answer(backend)
            no_label = good.copy()
            del no_label["prover"]
            no_draft = good.copy()
            del no_draft["draft"]
            for bad in (self.answer(other), no_label, no_draft, dict(good, draft={}),
                        dict(good, draft={"prover": other})):
                with self.subTest(backend=backend, bad=bad):
                    self.invoke(backend, [bad], failure="exact-g16")
            bad = dict(query="age", method_name="exact-g16-linkable-mldsa44", api="draft",
                       admitted=True, prover=other)
            self.invoke(backend, [good, bad], failure="exact-g16")

    def test_require_results_and_successful_exit(self):
        self.invoke(None, [], failure="exact-g16")
        self.invoke(None, [self.answer("portable")], status=1, failure="exact-g16")


if __name__ == "__main__":
    unittest.main()
