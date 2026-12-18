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
  done < "$TMPDIR/exact-g16"
  exit "$STATUS"
fi
if [[ $2 == circuit ]]; then
  while read -r row; do printf 'SPARQ-BENCH-RESULT @ID@ %s\n' "$row"; done < "$TMPDIR/circuit"
  exit 0
fi
while read -r row; do printf 'SPARQ-BENCH-RESULT @ID@ %s\n' "$row"; done < "$TMPDIR/disclosure-zkrdf"
case $SWAP in
  shared) mv "$TMPDIR/replacement" "$CARGO_TARGET_DIR/$CARGO_BUILD_TARGET/release/examples/measure_routing" ;;
  private) mv "$TMPDIR/replacement" "$0" ;;
esac
'''


LICENCE = ("age", "flag", "flag-open", "export-select", "export-construct", "name")
DISCLOSURE = ("full", "ecdsa-sd", "bbs", "zkrdf")


def comparisons(methods, queries):
    return [dict(method_name=m, query=q) for q in queries for m in methods]


def payment(label):
    return dict(method_name="exact-g16", query="payment-bag", api="draft", prover=label,
                admitted=True, result={"head": {"vars": ["id"]}, "results": {"bindings": []}})


class RoutingWrapper(unittest.TestCase):
    def invoke(self, backend, rows, *, swap="", status=0, failure=None, artifact="",
               tee=None, disclosure=None, circuit=None, queries="age"):
        requested = {q.strip() for q in queries.split(",")} if queries else set(LICENCE)
        selected = [q for q in LICENCE if q in requested]
        streams = {
            "tee-native": comparisons(["tee-native"], LICENCE) if tee is None else tee,
            "disclosure-zkrdf": comparisons(DISCLOSURE, selected) if disclosure is None else disclosure,
            "exact-g16": rows,
        }
        if circuit is not None:
            streams["circuit"] = circuit
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, code in (("cargo", CARGO), ("nargo", "#!/bin/sh\nexit 0\n"),
                               ("bb", "#!/bin/sh\nexit 0\n")):
                (root / name).write_text(code)
                (root / name).chmod(0o755)
            (root / "measure_routing_native").write_text(r"""#!/usr/bin/env bash
set -eu
[[ $SPARQ_ROUTING_FRAMED == 1 ]]
while read -r row; do printf 'SPARQ-BENCH-RESULT @ID@ %s\n' "$row"; done < "$TMPDIR/tee-native"
""")
            (root / "measure_routing").write_text(ANSWERS)
            (root / "replacement").write_text(ANSWERS.replace("@ID@", "other"))
            (root / "replacement").chmod(0o755)
            for step, records in streams.items():
                (root / step).write_text("".join(json.dumps(r) + "\n" for r in records))
            env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"],
                       TMPDIR=tmp, CARGO_TARGET_DIR=str(root / "target"),
                       CARGO_BUILD_TARGET="x86_64-unknown-linux-gnu", ARTIFACT=artifact,
                       SKIP_CIRCUIT="1" if circuit is None else "0",
                       SWAP=swap, STATUS=str(status), ROUTING_QUERIES=queries)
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
            if not failure:
                self.assertIs(done["skip_circuit"], circuit is None)
                self.assertEqual(done["routing_queries"], sorted(requested))
            self.assertEqual(list(root.rglob(".routing.*")), [])
            selection = root / "selection"
            if swap or failure in ("build-answers", "tee-native", "disclosure-zkrdf"):
                self.assertFalse(selection.exists())
            else:
                self.assertEqual(selection.read_text().strip(), backend or "portable")
                path = Path((root / "executable").read_text().strip())
                self.assertTrue(path.parent.name.startswith(".routing."))
            if swap:
                self.assertIn("driver changed", Path(done["log"]).read_text())
            if artifact in ("foreign", "mixed"):
                self.assertIn("another build", Path(done["log"]).read_text())
            # A failed step must publish none of its rows, even the valid prefix.
            forwarded = []
            for step, records in streams.items():
                if failure in ("build-answers", step):
                    break
                forwarded.extend(RESULT + json.dumps(row) for row in records)
            self.assertEqual(lines[:-1], forwarded)

    @staticmethod
    def answer(label):
        return dict(query="age", method_name="exact-g16", api="answers", admitted=True,
                    prover=label, result={"Ask": True},
                    draft=dict(api="draft", prover=label, result={"Ask": True}))

    def test_age_requires_a_true_answer_and_matching_draft(self):
        for label in ("portable", "arkworks"):
            good = self.answer(label)
            draft = good["draft"]
            no_result = dict(good)
            del no_result["result"]
            no_draft_result = dict(draft)
            del no_draft_result["result"]
            false_draft = dict(draft, result={"Ask": False})
            for bad in (no_result, dict(good, draft=no_draft_result),
                        dict(no_result, draft=no_draft_result), dict(good, draft=false_draft),
                        dict(good, result={"Ask": False}, draft=false_draft),
                        dict(good, draft=dict(draft, result={"Ask": 1})),
                        dict(good, draft=dict(draft, api="answers")),
                        dict(good, draft=dict(draft, prover="other"))):
                with self.subTest(label=label, bad=bad):
                    self.invoke(label, [bad], failure="exact-g16")

    def test_admission_result_and_refusal(self):
        for label in ("portable", "arkworks"):
            bag = payment(label)
            missing = dict(bag)
            del missing["admitted"]
            no_result = dict(bag)
            del no_result["result"]
            refusal = dict(no_result, admitted=False)
            for bad in (missing, no_result, dict(bag, result=None), dict(bag, reason="Refused"),
                        refusal, dict(refusal, reason=" "), dict(bag, admitted=False, reason="Refused"),
                        *(dict(bag, admitted=value) for value in (1, "true", None))):
                with self.subTest(label=label, bad=bad):
                    self.invoke(label, [bad], queries="payment-bag", failure="exact-g16")

    def test_require_each_comparison_once(self):
        native = comparisons(["tee-native"], LICENCE)
        age = comparisons(DISCLOSURE, ["age"])
        circuit = comparisons(["circuit"], ["age"])
        for label in ("portable", "arkworks"):
            exact = [self.answer(label)]
            self.invoke(label, exact, circuit=circuit)
            for bad in (native[:-1], [*native[:-1], native[0]], [*native, native[0]]):
                self.invoke(label, exact, tee=bad, failure="tee-native")
            for bad in ([r for r in age if r["method_name"] != "bbs"], [*age, age[0]],
                        [*age, dict(age[0], query="flag")]):
                self.invoke(label, exact, disclosure=bad, failure="disclosure-zkrdf")
            for bad in ([], circuit * 2, comparisons(["circuit"], ["flag"])):
                self.invoke(label, exact, circuit=bad, failure="circuit")

    def test_draft_only_has_no_disclosure_or_circuit_queries(self):
        for label in ("portable", "arkworks"):
            self.invoke(label, [payment(label)], queries="payment-bag", disclosure=[], circuit=[])
            self.invoke(label, [payment(label)], queries="payment-bag", tee=[], failure="tee-native")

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
                     admitted=True, prover="portable", result={"Ask": True})
        self.invoke(None, [self.answer("portable"), extra], artifact="mixed", failure="exact-g16")

    def test_reject_replacement_even_if_it_reports_the_requested_backend(self):
        for backend, other in (("portable", "arkworks"), ("arkworks", "portable")):
            for label in (backend, other):
                for swap in ("shared", "private"):
                    with self.subTest(backend=backend, label=label, swap=swap):
                        self.invoke(backend, [self.answer(label)], swap=swap, failure="exact-g16")

    def test_methods_must_match_the_step(self):
        good = self.answer("portable")
        self.invoke(None, [good], disclosure=[good], failure="disclosure-zkrdf")
        for method in ("full", "exact-g16-old"):
            extra = dict(method_name=method, query="age", api="draft", admitted=True, prover="portable", result={"Ask": True})
            self.invoke(None, [good, extra], failure="exact-g16")

    def test_one_primary_per_selected_query(self):
        for label in ("portable", "arkworks"):
            age = self.answer(label)
            linked = [dict(method_name="exact-g16-linkable-" + suite, api="draft",
                           query="age", admitted=True, prover=label, result={"Ask": True})
                      for suite in ("ed25519", "mldsa44")]
            self.invoke(label, linked, failure="exact-g16")
            self.invoke(label, [age, *linked, linked[0]], failure="exact-g16")
            self.invoke(label, [age, dict(linked[0], result=None)], failure="exact-g16")
            self.invoke(label, [age, age], failure="exact-g16")
            self.invoke(label, [dict(age, api="draft")], failure="exact-g16")
            self.invoke(label, [dict(age, admitted=False)], failure="exact-g16")
            self.invoke(label, [age], queries="age,flag", failure="exact-g16")
            self.invoke(label, [age], queries="", failure="exact-g16")
            refusal = dict(method_name="exact-g16", query="flag", api="answers",
                           admitted=False, prover=label, reason="Refused")
            draft = payment(label)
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
                       admitted=True, prover=other, result={"Ask": True})
            self.invoke(backend, [good, bad], failure="exact-g16")

    def test_require_results_and_successful_exit(self):
        self.invoke(None, [], failure="exact-g16")
        self.invoke(None, [self.answer("portable")], status=1, failure="exact-g16")


if __name__ == "__main__":
    unittest.main()
