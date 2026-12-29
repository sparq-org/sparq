"""Exercise the routing wrapper with replaceable Cargo artifacts."""
from copy import deepcopy
from hashlib import sha256
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest


WRAPPER = Path(__file__).resolve().parents[2] / "proof-methods/bench-routing.sh"
REFERENCE = WRAPPER.with_name("routing-fixtures.json")
FIXTURE = json.loads(REFERENCE.read_bytes())
FIXTURE_HASH = sha256(REFERENCE.read_bytes()).hexdigest()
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
if mode == "fixture-build":
    (root / "changed").replace(root / "proof-methods/routing-fixtures.json")
'''

ANSWERS = r'''#!/usr/bin/env bash
set -eu
[[ $SPARQ_ROUTING_FRAMED == 1 ]]
[[ ! -v SPARQ_ROUTING_BUILD_ID ]]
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
  if [[ $ARTIFACT == unterminated ]]; then
    printf 'SPARQ-BENCH-RESULT @ID@ %s' "$(<"$TMPDIR/circuit")"
    exit 0
  fi
  while read -r row; do printf 'SPARQ-BENCH-RESULT @ID@ %s\n' "$row"; done < "$TMPDIR/circuit"
  if [[ $ARTIFACT == fixture-end ]]; then mv "$TMPDIR/changed" "$TMPDIR/proof-methods/routing-fixtures.json"; fi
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
DRAFT = ("join-absence", "payment-bag", "group-count", "age-subject", "age-trust",
         "age-validity", "age-freshness", "age-holder", "age-status", "age-agreed",
         "age-checked", "age-multiple")
XSD = "http://www.w3.org/2001/XMLSchema#"


# Synthetic timings and sizes. Repetitions follow the requested driver arguments.
def summary():
    return dict(q1=1, median=2, q3=3)


def measurement():
    return dict(holder=summary(), verifier=summary(), presentation_bytes=1)


def setup():
    return dict(key_bytes=1, setup_s=1, key_generation_s=1, key_validation_s=1,
                key_check_cold_s=1, key_check_cached_s=1, prepare_s=2)


def literal(value, datatype):
    return dict(type="literal", value=value, datatype=XSD + datatype)


def select(names, rows):
    return dict(head=dict(vars=names), results=dict(bindings=rows))


def query_text(query):
    return FIXTURE["text"][query if query in FIXTURE["text"] else "age"]


def metadata(method, query):
    fields = dict(FIXTURE["policies"][query], **FIXTURE["methods"].get(method, {}))
    if method.startswith("exact-g16-linkable-") and query == "age":
        fields["checks"] = []
    return dict(set="routing", method_name=method, query=query, query_text=query_text(query), **fields)


def result(query):
    if query == "payment-bag":
        return select(["v"], [{"v": literal(v, "decimal")} for v in ("1250.00", "1250.00", "1310.50")])
    if query == "group-count":
        return select(["g", "n"], [
            dict(g=dict(type="uri", value=f"urn:g{i}"), n=literal("16", "integer"))
            for i in range(4)
        ])
    if query in ("name", "export-select"):
        variables = ["name"] if query == "name" else ["o", "p", "s"]
        return {"Select": dict(variables=variables, rows=deepcopy(FIXTURE["select"][query]))}
    if query == "export-construct":
        lines = [f"{s} {p} {o} .\n" for o, p, s in FIXTURE["select"]["export-select"]]
        return {"Graph": dict(ntriples="".join(lines))}
    return {"Ask": query != "age-subject"}


def comparisons(methods, queries, reps=1):
    rows = []
    for q in queries:
        for method in methods:
            if ((method == "full" and q == "export-construct")
                    or (method in ("ecdsa-sd", "bbs", "zkrdf")
                        and q in ("export-select", "export-construct", "name"))):
                rows.append(dict(metadata(method, q), admitted=False, reason="Refused"))
                continue
            row = dict(metadata(method, q), admitted=True, reps=reps, unit="milliseconds",
                       result=result(q), **measurement())
            if method == "tee-native":
                row.update(evaluation=summary(), token_sign=summary(), attestation_bytes=1)
            else:
                row["result_kind"] = "exact" if method in ("full", "circuit") else "contained"
                row.update(issuer=summary())
            if method == "circuit":
                row["prepare_s"] = 1
            rows.append(row)
    return rows


def draft(label, query, method="exact-g16", reps=1):
    return dict(metadata(method, query), api="draft", prover=label, admitted=True,
                unit="milliseconds", result_kind="exact",
                result=result(query), reps=reps, issuer=summary(), proof_bytes=1,
                **setup(), **measurement())


def payment(label):
    return draft(label, "payment-bag")


def refusal(label, query):
    return dict(metadata("exact-g16", query), api="answers", admitted=False,
                prover=label, reason="Refused", **setup())


def complete(label, reps=1):
    linked = [draft(label, q, "exact-g16-linkable-" + suite, reps)
              for q in ("age", "join-absence", "payment-bag", "group-count")
              for suite in ("ed25519", "mldsa44")]
    return [*linked, RoutingWrapper.answer(label, reps), *(refusal(label, q) for q in LICENCE[1:]),
            *(draft(label, q, reps=reps) for q in DRAFT)]


class RoutingWrapper(unittest.TestCase):
    def invoke(self, backend, rows, *, swap="", status=0, failure=None, artifact="",
               tee=None, disclosure=None, circuit=None, queries="age",
               reps=1, circuit_reps=1, raw=None, diagnostic=None, sink=None):
        requested = {q.strip() for q in queries.split(",")} if queries else set(LICENCE + DRAFT)
        selected = [q for q in LICENCE if q in requested]
        streams = {
            "tee-native": comparisons(["tee-native"], LICENCE, reps) if tee is None else tee,
            "disclosure-zkrdf": comparisons(DISCLOSURE, selected, reps) if disclosure is None else disclosure,
            "exact-g16": rows,
        }
        if circuit is not None:
            streams["circuit"] = circuit
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            wrapper = WRAPPER
            if artifact.startswith("fixture-"):
                # Change a private copy only. The working fixture stays untouched.
                wrapper = root / "proof-methods" / WRAPPER.name
                wrapper.parent.mkdir()
                shutil.copy(WRAPPER, wrapper)
                shutil.copy(WRAPPER.with_name("check_routing.py"), wrapper.parent)
                initial = deepcopy(FIXTURE)
                if artifact == "fixture-missing":
                    del initial["select"]["name"]
                if artifact == "fixture-between":
                    initial["select"]["name"] = [['"Alex Old"']]
                (wrapper.parent / REFERENCE.name).write_text(json.dumps(initial))
                (root / "changed").write_bytes(REFERENCE.read_bytes())
            for name, code in (("cargo", CARGO), ("nargo", "#!/bin/sh\nexit 0\n"),
                               ("bb", "#!/bin/sh\nexit 0\n")):
                (root / name).write_text(code)
                (root / name).chmod(0o755)
            (root / "measure_routing_native").write_text(r"""#!/usr/bin/env bash
set -eu
[[ $SPARQ_ROUTING_FRAMED == 1 ]]
[[ ! -v SPARQ_ROUTING_BUILD_ID ]]
while read -r row; do printf 'SPARQ-BENCH-RESULT @ID@ %s\n' "$row"; done < "$TMPDIR/tee-native"
if [[ $ARTIFACT == fixture-between ]]; then mv "$TMPDIR/changed" "$TMPDIR/proof-methods/routing-fixtures.json"; fi
""")
            (root / "measure_routing").write_text(ANSWERS)
            (root / "replacement").write_text(ANSWERS.replace("@ID@", "other"))
            (root / "replacement").chmod(0o755)
            for step, records in streams.items():
                (root / step).write_text("".join(json.dumps(r) + "\n" for r in records))
            if raw is not None:
                (root / "exact-g16").write_text(raw + "\n")
            env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"],
                       TMPDIR=tmp, CARGO_TARGET_DIR=str(root / "target"),
                       CARGO_BUILD_TARGET="x86_64-unknown-linux-gnu", ARTIFACT=artifact,
                       SKIP_CIRCUIT="1" if circuit is None else "0",
                       SWAP=swap, STATUS=str(status))
            if failure == "summary":
                # Observe the single checker without recording the build ID.
                env["TEST_PYTHON"] = sys.executable
                (root / "python3").write_text(r"""#!/usr/bin/env bash
set -eu
if [[ $1 == */check_routing.py && $2 != artifact ]]; then
  [[ -n $SPARQ_ROUTING_BUILD_ID && $* != *"$SPARQ_ROUTING_BUILD_ID"* ]]
  echo "$2 $# ${SPARQ_ROUTING_BUILD_ID:+set}" >> "$TMPDIR/checks"
fi
exec "$TEST_PYTHON" "$@"
""")
                (root / "python3").chmod(0o755)
            if queries is None:
                env.pop("ROUTING_QUERIES", None)
            else:
                env["ROUTING_QUERIES"] = queries
            env.pop("EXACT_PROVER", None)
            if backend is not None:
                env["EXACT_PROVER"] = backend
            p = subprocess.run([wrapper, str(reps), str(circuit_reps)], env=env,
                               stdout=sink or subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=30)
            if sink is not None:
                self.assertNotEqual(p.returncode, 0)
                self.assertTrue((root / "selection").exists())
                self.assertEqual(list(root.rglob(".routing.*")), [])
                return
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
                self.assertEqual((done["reps"], done["circuit_reps"]), (reps, circuit_reps))
            self.assertEqual(list(root.rglob(".routing.*")), [])
            selection = root / "selection"
            if swap or failure in ("fixture", "build-answers", "tee-native", "disclosure-zkrdf"):
                self.assertFalse(selection.exists())
            else:
                self.assertEqual(selection.read_text().strip(), backend or "portable")
                path = Path((root / "executable").read_text().strip())
                self.assertTrue(path.parent.name.startswith(".routing."))
            if swap:
                self.assertIn("driver changed", Path(done["log"]).read_text())
            if artifact in ("foreign", "mixed"):
                self.assertIn("another build", Path(done["log"]).read_text())
            if failure == "summary":
                self.assertEqual((root / "checks").read_text().splitlines(),
                                 [f"{backend or 'portable'} 8 set"])
            if diagnostic:
                self.assertIn(diagnostic, Path(done["log"]).read_text())
            if failure:
                self.assertEqual(lines[:-1], [])
            else:
                self.assertEqual(done["fixture_sha256"], FIXTURE_HASH)
                self.assertTrue(p.stdout.endswith("\n"))
                self.assertEqual(lines[:-1], [
                    RESULT + json.dumps(dict(row, fixture_sha256=FIXTURE_HASH),
                                        sort_keys=True, separators=(",", ":"))
                    for records in streams.values() for row in records
                ])

    @staticmethod
    def answer(label, reps=1):
        return dict(metadata("exact-g16", "age"), api="answers", admitted=True,
                    unit="milliseconds", result_kind="exact",
                    prover=label, result={"Ask": True}, issuer=summary(), reps=reps,
                    proving_ms=summary(), **setup(), **measurement(),
                    draft=dict(api="draft", prover=label, result={"Ask": True}, proof_bytes=1,
                               **measurement()))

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

    def test_each_comparison_needs_a_decision_and_outcome(self):
        for label in ("portable", "arkworks"):
            age = [self.answer(label)]
            disclosure = comparisons(DISCLOSURE, ["age"])
            bbs = metadata("bbs", "age")
            refused = dict(bbs, admitted=False, reason="Refused")
            disclosure[2] = refused
            self.invoke(label, age, disclosure=disclosure)
            for bad in (bbs, dict(refused, reason=" "), dict(refused, admitted=0),
                        dict(refused, result={"Ask": True})):
                disclosure[2] = bad
                self.invoke(label, age, disclosure=disclosure, failure="disclosure-zkrdf")
            circuit = comparisons(["circuit"], ["age"])
            del circuit[0]["result"]
            self.invoke(label, age, circuit=circuit, failure="circuit")
            tee = comparisons(["tee-native"], LICENCE)
            tee[-1]["admitted"] = "yes"
            self.invoke(label, age, tee=tee, failure="tee-native")

    def test_typed_payment_bag_with_linkable_rows_first(self):
        for label in ("portable", "arkworks"):
            linked = [draft(label, "payment-bag", "exact-g16-linkable-" + suite)
                      for suite in ("ed25519", "mldsa44")]
            linked[0]["result"]["results"]["bindings"].reverse()
            self.invoke(label, [*linked, payment(label)], queries="payment-bag")
            lost = payment(label)
            lost["result"]["results"]["bindings"].pop(0)
            changed = payment(label)
            changed["result"]["results"]["bindings"][1]["v"]["datatype"] = XSD + "double"
            for bad in (lost, changed, dict(payment(label), result={"Ask": True}),
                        dict(payment(label), result=select(["id"], []))):
                self.invoke(label, [*linked, bad], queries="payment-bag", failure="exact-g16")
            self.invoke(label, [lost], queries="payment-bag", failure="exact-g16")

    def test_adapter_and_draft_select_agree_as_typed_bags(self):
        row = self.answer("portable")
        row.update(metadata("exact-g16", "name"), result=result("name"))
        cells = [{"name": dict(type="literal", value="Alex Example")}]
        row["draft"]["result"] = select(["name"], cells)
        linked = draft("portable", "name", "exact-g16-linkable-ed25519")
        linked["result"] = select(["name"], cells * 2)
        self.invoke(None, [row], queries="name")
        self.invoke(None, [linked, row], queries="name", failure="exact-g16")
        row["result"]["Select"]["rows"] *= 2
        self.invoke(None, [row], queries="name", failure="exact-g16")
        cells *= 2
        self.invoke(None, [linked, row], queries="name", failure="exact-g16")
        row["result"] = result("name")
        row["draft"]["result"] = select(["name"], [{"name": literal("Alex Example", "decimal")}])
        self.invoke(None, [row], queries="name", failure="exact-g16")

    def test_licence_selects_match_the_plain_engine(self):
        query = "export-select"
        exact = [refusal("portable", query)]
        circuit = comparisons(["circuit"], [query])
        export = circuit[0]["result"]["Select"]
        export["variables"].reverse()
        export["rows"].reverse()
        for row in export["rows"]:
            row.reverse()
        self.invoke(None, exact, queries=query, circuit=circuit)
        rows = export["rows"]
        for wrong in (rows[:-1], rows + rows[:1], rows[:-1] + rows[:1]):
            export["rows"] = wrong
            self.invoke(None, exact, queries=query, circuit=circuit, failure="circuit")
        disclosure = comparisons(DISCLOSURE, ["name"])
        for wrong in ([], [['<urn:Alex>']], [['"Alex Example"'], ['"Alex Example"']]):
            disclosure[0]["result"]["Select"]["rows"] = wrong
            self.invoke(None, [refusal("portable", "name")], queries="name",
                        disclosure=disclosure, failure="disclosure-zkrdf")

    def test_construct_compares_sets_of_complete_triples(self):
        tee = comparisons(["tee-native"], LICENCE)
        graph = next(r for r in tee if r["query"] == "export-construct")["result"]["Graph"]
        triples = graph["ntriples"].splitlines()
        graph["ntriples"] = "\n".join(triples[::-1] + triples[:1])
        self.invoke(None, [self.answer("portable")], tee=tee)
        for wrong in ("", "\n".join(triples[1:]), graph["ntriples"].replace("Alex Example", "Alex"),
                      graph["ntriples"] + "\n<urn:s> <urn:p> <urn:o> ."):
            graph["ntriples"] = wrong
            self.invoke(None, [self.answer("portable")], tee=tee, failure="tee-native")

    def test_quartiles_require_milliseconds(self):
        circuit = comparisons(["circuit"], ["age"])
        del circuit[0]["unit"]
        self.invoke(None, [self.answer("portable")], circuit=circuit, failure="circuit")
        circuit[0]["unit"] = "seconds"
        for key in ("holder", "verifier", "issuer"):
            circuit[0][key] = {k: v / 1000 for k, v in circuit[0][key].items()}
        self.invoke(None, [self.answer("portable")], circuit=circuit, failure="circuit")
        row = self.answer("portable")
        row["draft"]["unit"] = "seconds"
        self.invoke(None, [row], failure="exact-g16")

    def test_query_text_is_bound_even_without_a_comparison(self):
        circuit = comparisons(["circuit"], ["age"])
        circuit[0]["query_text"] = "ASK {}"
        self.invoke(None, [self.answer("portable")], circuit=circuit, failure="circuit")
        row = payment("portable")
        row["query_text"] = query_text("group-count")
        self.invoke(None, [row], queries="payment-bag", failure="exact-g16")
        row = refusal("portable", "name")
        del row["query_text"]
        self.invoke(None, [row], queries="name", failure="exact-g16")
        row = self.answer("portable")
        row["draft"]["query_text"] = "ASK {}"
        self.invoke(None, [row], failure="exact-g16")

    def test_one_complete_reference_across_build_and_steps(self):
        self.invoke(None, [], artifact="fixture-build", failure="fixture",
                    diagnostic="fixture changed during build")
        self.invoke(None, [], artifact="fixture-missing", failure="fixture",
                    diagnostic="Incomplete licence SELECT")
        tee = comparisons(["tee-native"], LICENCE)
        tee[-1]["result"]["Select"]["rows"] = [['"Alex Old"']]
        self.invoke(None, [refusal("portable", "name")], queries="name", tee=tee,
                    artifact="fixture-between", failure="disclosure-zkrdf",
                    diagnostic="Unexpected name bindings")

    def test_policy_and_suite_swaps_cannot_relabel_measurements(self):
        for label in ("portable", "arkworks"):
            rows = complete(label)
            trust, multiple = (next(r for r in rows if r["query"] == q)
                               for q in ("age-trust", "age-multiple"))
            trust["query"], multiple["query"] = multiple["query"], trust["query"]
            self.invoke(label, rows, queries=None, failure="exact-g16", diagnostic="credentials")
            rows = complete(label)
            ed, ml = rows[:2]
            ed["method_name"], ml["method_name"] = ml["method_name"], ed["method_name"]
            self.invoke(label, rows, queries=None, failure="exact-g16", diagnostic="suite")

    def test_every_policy_field_is_checked(self):
        check = runpy.run_path(str(WRAPPER.with_name("check_routing.py")))["check_record"]
        rows = comparisons(["tee-native", *DISCLOSURE, "circuit"], LICENCE) + complete("portable")
        for row in rows:
            check(row, "portable", 1)
            for key in ("set", "method", "suite", "variant", "question", "credentials", "issuers",
                        "checks", "fixture_sha256"):
                with self.subTest(query=row["query"], method=row["method_name"], key=key):
                    if key in row:
                        with self.assertRaises(SystemExit):
                            check({k: v for k, v in row.items() if k != key}, "portable", 1)
                    for invalid in (None, True, 1.0, ["wrong"]):
                        with self.assertRaises(SystemExit):
                            check(dict(row, **{key: invalid}), "portable", 1)
        for bounds in (None, {}, {"credentials": True}, {"credentials": 4}):
            with self.assertRaises(SystemExit):
                check(dict(self.answer("portable"), bounds=bounds), "portable", 1)

    def test_strict_json_and_line_framing(self):
        row = self.answer("portable")
        text = json.dumps(row)
        self.invoke(None, [row], raw=json.dumps(row, separators=(",", ":")))
        for prefix in ('"result_kind":"contained",', '"unit":"seconds",',
                       '"other":{"x":1,"\\u0078":2},'):
            self.invoke(None, [row], raw="{" + prefix + text[1:], failure="exact-g16",
                        diagnostic="Duplicate JSON key")
        for invalid in ("NaN", "Infinity", "-Infinity", "1e999", "-1e9999"):
            self.invoke(None, [row], raw='{"other":[' + invalid + '],' + text[1:],
                        failure="exact-g16", diagnostic="Nonfinite JSON")
        self.invoke(None, [row], circuit=comparisons(["circuit"], ["age"]),
                    artifact="unterminated", failure="circuit", diagnostic="Unterminated")

    @unittest.skipUnless(Path("/dev/full").exists(), "needs a failing output device")
    def test_publish_failure_is_not_success(self):
        with open("/dev/full", "wb") as sink:
            self.invoke(None, [self.answer("portable")], sink=sink)

    def test_unordered_select_graph_and_draft_term_shapes(self):
        check = runpy.run_path(str(WRAPPER.with_name("check_routing.py")))["check_record"]
        name, export = comparisons(["tee-native"], ["name", "export-construct"])
        name["result"]["Select"]["order"] = "Bag"
        check(name, "portable", 1)
        for key, value in (("order", "Ordered"), ("extra", 1)):
            wrong = deepcopy(name)
            wrong["result"]["Select"][key] = value
            with self.assertRaisesRegex(SystemExit, "unordered SELECT"):
                check(wrong, "portable", 1)
        export["result"]["Graph"]["nquads"] = ""
        with self.assertRaisesRegex(SystemExit, "CONSTRUCT"):
            check(export, "portable", 1)
        row = self.answer("portable")
        row.update(metadata("exact-g16", "name"), result=result("name"))
        for term in ({"type": "literal", "value": "Alex Example", "xml:lang": "en"},
                     {"type": "bnode", "value": "Alex Example"}):
            row["draft"]["result"] = select(["name"], [{"name": term}])
            with self.assertRaisesRegex(SystemExit, "Unexpected routing term"):
                check(row, "portable", 1)

    def test_refusals_carry_no_result_measurements(self):
        check = runpy.run_path(str(WRAPPER.with_name("check_routing.py")))["check_record"]
        bbs = comparisons(["bbs"], ["name"])[0]
        for row in (bbs, refusal("portable", "flag")):
            self.assertIsNone(check(row, "portable", 1))
            for key in ("unit", "result_kind", "reps", "holder", "verifier", "issuer",
                        "evaluation", "token_sign", "proving_ms", "presentation_bytes",
                        "proof_bytes", "attestation_bytes", "constraints", "other_s", "elapsed_ms"):
                with self.assertRaisesRegex(SystemExit, "Invalid refusal"):
                    check(dict(row, **{key: None}), "portable", 1)
        with self.assertRaisesRegex(SystemExit, "Invalid refusal"):
            check(dict(bbs, prepare_s=1), "portable", 1)

    def test_linkable_rows_have_no_policy_checks(self):
        linked = draft("portable", "age-trust", "exact-g16-linkable-ed25519")
        self.invoke(None, [draft("portable", "age-trust"), linked], queries="age-trust",
                    failure="exact-g16", diagnostic="Unexpected linkable query")

    def test_guarantee_matches_each_method(self):
        disclosure = comparisons(DISCLOSURE, ["age"])
        disclosure[2]["result_kind"] = "exact"
        self.invoke(None, [self.answer("portable")], disclosure=disclosure, failure="disclosure-zkrdf")
        for nested in (False, True):
            row = self.answer("portable")
            target = row["draft"] if nested else row
            target["result_kind"] = "contained"
            self.invoke(None, [row], failure="exact-g16")
        tee = comparisons(["tee-native"], LICENCE)
        tee[0]["result_kind"] = "exact"
        self.invoke(None, [self.answer("portable")], tee=tee)
        tee[0]["result_kind"] = "contained"
        self.invoke(None, [self.answer("portable")], tee=tee, failure="tee-native")

    def test_default_queries_and_repetition_counts(self):
        for selection, label in ((None, "portable"), ("", "arkworks")):
            exact = complete(label, 21)
            tee = comparisons(["tee-native"], LICENCE, 21)
            disclosure = comparisons(DISCLOSURE, LICENCE, 21)
            circuit = comparisons(["circuit"], LICENCE, 5)
            rows = tee + disclosure + exact + circuit
            self.assertEqual((len(rows), sum(r["admitted"] for r in rows)), (62, 47))
            options = dict(queries=selection, tee=tee, disclosure=disclosure, circuit=circuit)
            self.invoke(label, exact, **options, reps=21, circuit_reps=5)
            self.invoke(label, exact[:-1], **options, reps=21, circuit_reps=5, failure="exact-g16")
            self.invoke(label, exact, **options, failure="tee-native")
            self.invoke(label, exact, **options, reps=21, failure="circuit")
            exact[-1]["reps"] = 1
            self.invoke(label, exact, **options, reps=21, circuit_reps=5, failure="exact-g16")

    def test_measurement_fields_for_every_admitted_fixture(self):
        # Check each field independently without spawning a driver for every cell.
        check = runpy.run_path(str(WRAPPER.with_name("check_routing.py")))["check_record"]
        rows = comparisons(["tee-native", *DISCLOSURE, "circuit"], LICENCE) + complete("portable")
        for row in rows:
            check(row, "portable", 1)
            if not row["admitted"]:
                continue
            for obj in (row, row.get("draft", {})):
                for key, value in list(obj.items()):
                    if (key in ("unit", "result_kind", "query_text") or key.endswith(("_bytes", "_s"))
                            or isinstance(value, dict) and "median" in value):
                        with self.subTest(method=row["method_name"], query=row["query"], key=key):
                            del obj[key]
                            with self.assertRaises(SystemExit):
                                check(row, "portable", 1)
                            obj[key] = value

    def test_admitted_measurements_must_be_complete(self):
        for label in ("portable", "arkworks"):
            row = self.answer(label)
            for record in (row, row["draft"]):
                for field in ("holder", "verifier", "key_bytes", "presentation_bytes", "proof_bytes"):
                    record.pop(field, None)
            self.invoke(label, [row], failure="exact-g16")
        for nested, keys in ((False, ("holder", "verifier", "presentation_bytes", "key_bytes", "reps")),
                             (True, ("holder", "verifier", "presentation_bytes", "proof_bytes"))):
            for key in keys:
                row = self.answer("portable")
                del (row["draft"] if nested else row)[key]
                self.invoke(None, [row], failure="exact-g16")
        for key, value in (("reps", True), ("presentation_bytes", 0), ("key_bytes", -1),
                           ("holder", dict(summary(), q3=float("inf"))),
                           ("verifier", dict(summary(), median=float("nan"))),
                           ("proving_ms", dict(summary(), q1=4))):
            row = dict(self.answer("portable"), **{key: value})
            self.invoke(None, [row], failure="exact-g16")
        disclosure = comparisons(DISCLOSURE, ["age"])
        disclosure[-1]["reps"] = 3
        self.invoke(None, [self.answer("portable")], disclosure=disclosure, failure="disclosure-zkrdf")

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
        extra = draft("portable", "age", "exact-g16-linkable-ed25519")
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
            extra = comparisons([method], ["age"])[0]
            self.invoke(None, [good, extra], failure="exact-g16")

    def test_one_primary_per_selected_query(self):
        for label in ("portable", "arkworks"):
            age = self.answer(label)
            linked = [draft(label, "age", "exact-g16-linkable-" + suite)
                      for suite in ("ed25519", "mldsa44")]
            self.invoke(label, linked, failure="exact-g16")
            self.invoke(label, [age, *linked, linked[0]], failure="exact-g16")
            self.invoke(label, [age, dict(linked[0], result=None)], failure="exact-g16")
            self.invoke(label, [age, age], failure="exact-g16")
            self.invoke(label, [dict(age, api="draft")], failure="exact-g16")
            self.invoke(label, [dict(age, admitted=False)], failure="exact-g16")
            self.invoke(label, [age], queries="age,flag", failure="exact-g16")
            self.invoke(label, [age], queries="", failure="exact-g16")
            bag = payment(label)
            self.invoke(label, [age, bag], failure="exact-g16")
            self.invoke(label, [bag], queries="payment-bag")
            self.invoke(label, [*linked, bag, age, refusal(label, "flag")], queries="age, flag,payment-bag")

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
            bad = draft(other, "age", "exact-g16-linkable-mldsa44")
            self.invoke(backend, [good, bad], failure="exact-g16")

    def test_require_results_and_successful_exit(self):
        self.invoke(None, [], failure="exact-g16")
        self.invoke(None, [self.answer("portable")], status=1, failure="exact-g16")

    def test_checker_uses_environment_and_summary_failure_withholds_all_rows(self):
        self.invoke(None, [self.answer("portable")], circuit=comparisons(["circuit"], ["age"]),
                    failure="summary", artifact="fixture-end", diagnostic="fixture changed during the run")


if __name__ == "__main__":
    unittest.main()
