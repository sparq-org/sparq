"""Run with the same release example, Python dependencies and pins as measure.py."""

import json
import sys
import tempfile
import unittest
from argparse import Namespace
from pathlib import Path
from unittest.mock import patch

import measure
from cases import DATE, VC, case, typed


class Campaign(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.out = Path(temp.name)

    def run_cases(self, case, *options):
        args = ["measure.py", str(self.out), "--cases", f"^{case}$", *options]
        with patch.object(sys, "argv", args):
            measure.main()

    def rows(self, name):
        return [json.loads(line) for line in (self.out / name).read_text().splitlines()]

    def test_noir_baseline_survives_direct_refusal(self):
        case = "corpus-not-exists-fixed-pattern-removes-all"
        self.run_cases(case, "--path", "noir", "--gates-only")
        (baseline,) = self.rows("gates.jsonl")
        self.assertEqual(baseline["path"], "noir")
        self.assertNotIn("error", baseline)
        self.assertGreater(baseline["circuit_size"], 0)
        # The same case must run both ways in a fresh pair and resume cleanly.
        self.run_cases(case, "--admission")
        direct, noir = self.rows("admission.jsonl")
        self.run_cases(case, "--admission")
        self.assertEqual(self.rows("admission.jsonl"), [direct, noir])
        self.assertEqual((direct["path"], direct["status"]), ("acir", "refused"))
        self.assertIn("ACIR closed operator", direct["error"])
        self.assertEqual((noir["path"], noir["status"]), ("noir", "admitted"))
        self.assertEqual(noir["plan"], baseline["plan"])

    def test_profile_limits_are_refusals_in_the_inventory(self):
        args = Namespace(admission=True, gates_only=False, controls=False)
        for query, reason in [
            (
                "SELECT (MIN(?n) AS ?v) { VALUES ?n { 9999999999999999 } }",
                "ACIR numeric magnitude",
            ),
            (
                "SELECT (MAX(?n) AS ?v) { VALUES ?n { -9999999999999999 } }",
                "ACIR numeric magnitude",
            ),
            ("SELECT ?g { GRAPH ?g { ?s <urn:p> ?x } }", "ACIR released graph label"),
            (
                'ASK { ?s <urn:p> ?x FILTER(?x = "2025-06-01T00:00:00"^^<http://www.w3.org/2001/XMLSchema#dateTime>) }',
                "ACIR comparison literal class",
            ),
        ]:
            with self.subTest(query=query), tempfile.TemporaryDirectory() as tmp:
                fixture = case(query, ["<urn:a> <urn:p> <urn:b> ."], 2, 4)
                row = measure.attempt(Path(tmp), fixture, "acir", 1, args, {}, None)
                self.assertEqual(row["status"], "refused")
                result = measure.evidence([dict(row, case="query")], ["query"])
                self.assertIn(reason, result["query"]["acir"]["refusal"])

    def test_release_refusal_precedes_measurement_on_both_paths(self):
        fixture = case(
            "SELECT ?k WHERE { VALUES ?k { 'opaque'^^<urn:type> } } ORDER BY ?k",
            [""],
            1,
            2,
        )
        args = Namespace(admission=True, gates_only=False, controls=False)
        for path in ("acir", "noir"):
            with self.subTest(path=path), tempfile.TemporaryDirectory() as tmp:
                row = measure.attempt(Path(tmp), fixture, path, 1, args, {}, None)
                self.assertEqual(row["status"], "refused")
                self.assertIn("ORDER BY literal datatype or lexical form", row["error"])

    def test_envelope_profile_controls_and_resume(self):
        start = typed("urn:vc", VC + "validFrom", "2020-01-01T00:00:00Z", "dateTime")
        size = typed(
            "urn:entry",
            "https://www.w3.org/ns/credentials/status#statusSize",
            "1",
            "integer",
        )
        fixtures = {
            "absent": case("ASK {}", [""], 1, 2),
            "timestamp": case("ASK {}", [""], 1, 2, created=DATE),
            "string": case(
                "ASK {}", [""], 1, 2, created=DATE, createdDatatype="string"
            ),
            "date": case(
                "ASK {}", [""], 1, 2, created="2026-09-01", createdDatatype="date"
            ),
            "zero": case("ASK {}", [""], 1, 16, envelope={"status": True}),
            "padded": case(
                "ASK {}", [""], 1, 16, envelope={"status": True}, statusIndex="00"
            ),
            "from": case("ASK {}", [start], 1, 4, envelope={"validity": True}),
            "created": case(
                "ASK {}", [""], 1, 4, created=DATE, envelope={"validity": True}
            ),
            "size": case("ASK {}", [size], 1, 16, envelope={"status": True}),
            "suspension": case(
                "ASK {}",
                [""],
                1,
                16,
                envelope={"status": True},
                statusPurpose="suspension",
            ),
        }
        manifest = self.out / "coverage.json"
        reasons = {
            "string": "ACIR creation requires xsd:dateTime",
            "date": "ACIR creation requires xsd:dateTime",
            "padded": "ACIR padded status index",
            "from": "ACIR validity requires both endpoints",
            "created": "ACIR validity requires both endpoints",
            "size": "ACIR explicit statusSize",
            "suspension": "ACIR suspension status purpose",
        }
        entries = []
        for name in fixtures:
            entry = dict(id=name)
            if name in reasons:
                entry["reason"] = (
                    reasons[name] + " is not yet supported by the query method"
                )
            entries.append(entry)
        manifest.write_text(json.dumps({"cases": entries}))
        with patch.object(measure, "MANIFEST", manifest), patch.object(
            measure, "cases", return_value=fixtures.items()
        ):
            for mode in ("admission", "controls"):
                self.run_cases(".*", "--" + mode)
                rows = self.rows(mode + ".jsonl")
                self.assertEqual(len(rows), 2 * len(fixtures))
                for entry in entries:
                    direct, noir = [row for row in rows if row["case"] == entry["id"]]
                    self.assertEqual(
                        (noir["path"], noir["status"]), ("noir", "admitted")
                    )
                    self.assertEqual(direct["path"], "acir")
                    if "reason" in entry:
                        self.assertEqual(direct["status"], "refused")
                        self.assertEqual(direct["error"], entry["reason"])
                    else:
                        self.assertEqual(direct["status"], "admitted")
                        self.assertEqual(
                            direct["statement_sha256"], noir["statement_sha256"]
                        )
                    if mode == "controls":
                        self.assertEqual(noir["controls"], measure.CONTROLS)
                with patch.object(measure, "attempt") as retry:
                    self.run_cases(".*", "--" + mode)
                    retry.assert_not_called()

            invalid = dict(fixtures["zero"], statusIndex="1")
            for path, error in [
                ("acir", "ACIR constraint in status"),
                ("noir", "status index length"),
            ]:
                args = Namespace(admission=False, gates_only=False, controls=True)
                with self.subTest(path=path), tempfile.TemporaryDirectory() as tmp:
                    with self.assertRaisesRegex(RuntimeError, error):
                        measure.attempt(Path(tmp), invalid, path, 1, args, {}, None)

    def test_feature_controls_require_the_operator_rejection(self):
        for diagnostic in [
            "Assertion failed: table order at ops_closed_group.nr:1",
            "Assertion failed: operator rows at ops_closed_extend.nr:1",
        ]:
            command = [sys.executable, "-c", f"import sys; sys.exit({diagnostic!r})"]
            with self.assertRaisesRegex(RuntimeError, "wrong operator rejection"):
                measure.invoke(
                    self.out,
                    command,
                    reject=True,
                    expected=(
                        "Assertion failed: operator rows",
                        "ops_closed_group.nr:",
                    ),
                )

    def test_result_control_rejects_stale_binding_or_changed_private_table(self):
        target = self.out / "target"
        target.mkdir()
        (target / "noir.gz").touch()
        pkg = self.out / "pkg"
        pkg.mkdir()
        honest = "result = true\nstatement_binding = 1\nt0 = {len = 1}\n"
        (pkg / "Prover.toml").write_text(honest)
        for altered in [
            honest.replace("true", "false"),
            "result = false\nstatement_binding = 2\nt0 = {len = 0}\n",
        ]:
            (pkg / "Result.toml").write_text(altered)
            with self.assertRaisesRegex(ValueError, "unexpected result control"):
                measure.controls(self.out, "pkg", [])

    def test_catalogue_and_solid_release_cases_agree_on_the_statement(self):
        cases = [
            "bgp",
            "released-bindings",
            "consumer-degree",
            "solid-target-recycled-min",
            "corpus-aggregate-group-having",
        ]
        self.run_cases("(?:" + "|".join(cases) + ")", "--admission")
        records = self.rows("admission.jsonl")
        for name in cases:
            direct, noir = [r for r in records if r["case"] == name]
            self.assertEqual([direct["path"], noir["path"]], ["acir", "noir"])
            self.assertEqual(direct["status"], "admitted")
            self.assertEqual(noir["status"], "admitted")
            self.assertEqual(direct["statement_sha256"], noir["statement_sha256"])
            for row in (direct, noir):
                self.assertGreaterEqual(row["answer_verify_s"], 0)

    def test_feature_controls_run_on_both_backends(self):
        expected = {
            "corpus-aggregate-average-value": ["avg"],
            "sample-distinct-candidates": ["sample"],
            "corpus-path-negated-both-orientations": ["negated", "negated"],
        }
        with patch.object(measure, "invoke", wraps=measure.invoke) as run:
            self.run_cases("(?:" + "|".join(expected) + ")", "--controls")
        checks = [
            call.kwargs["expected"]
            for call in run.call_args_list
            if call.kwargs.get("expected")
        ]
        self.assertCountEqual(
            checks,
            [("Assertion failed: ASK result", "ops_core.nr:")]
            + [("Assertion failed: operator length", "table.nr:")] * 2
            + [("Assertion failed: operator rows", "ops_closed_group.nr:")] * 2
            + [("Assertion failed: operator length", "ops_path.nr:")] * 2,
        )
        rows = self.rows("controls.jsonl")
        self.assertEqual(len(rows), 6)
        for row in rows:
            self.assertEqual(row["operator_controls"], expected[row["case"]])
            self.assertEqual(row["controls"], measure.CONTROLS)

    def test_completion_requires_matching_repetitions_controls_and_attribution(self):
        rows = [
            dict(
                case="a",
                path=path,
                rep=i,
                verified=True,
                answer_verify_s=0,
                plan="p",
                statement_sha256="s",
            )
            for path in ("acir", "noir")
            for i in range(1, 6)
        ]

        def entry():
            return measure.evidence(rows, ["a"])["a"]

        self.assertFalse(entry()["paired"])
        del rows[0]["answer_verify_s"]
        with self.assertRaisesRegex(ValueError, "missing released answer verification"):
            entry()
        rows[0]["answer_verify_s"] = 0
        for row in (rows[0], rows[5]):
            row["controls"] = ["table", "result", "request_digest", "credential"]
        self.assertTrue(entry()["paired"])
        with self.assertRaisesRegex(ValueError, "unexpected output controls"):
            measure.evidence(rows, ["a"], {"a": {"operator_controls": ["avg"]}})
        self.assertFalse(entry()["complete"])
        for row in (rows[0], rows[5]):
            row.update(circuit_size=1, gadget_gates={"table": 1})
        self.assertTrue(entry()["complete"])
        rows[0]["gadget_gates"] = {}
        with self.assertRaisesRegex(ValueError, "incomplete gate attribution"):
            entry()
        rows[0]["gadget_gates"] = {"table": 1}
        rows.pop()
        self.assertFalse(entry()["paired"])
        rows.append(dict(rows[-1]))
        with self.assertRaisesRegex(ValueError, "duplicate repetition"):
            entry()
        rows[-1].update(rep=5, statement_sha256="different")
        with self.assertRaisesRegex(ValueError, "statement_sha256 mismatch"):
            entry()

    def test_issuer_controls_and_interrupted_checkpoint(self):
        case = "e2-ask-forged-issuer-claim"
        self.run_cases(case, "--admission")
        rows = self.rows("admission.jsonl")
        self.assertEqual([r["status"] for r in rows], ["refused", "refused"])
        self.assertTrue(all("issuer authorization set" in r["error"] for r in rows))
        # Interrupt a second case just before publication. Only the first
        # case is durable and the second must be retried on resume.
        with patch.object(
            Path, "replace", side_effect=OSError("interrupted")
        ), self.assertRaisesRegex(OSError, "interrupted"):
            self.run_cases("bgp", "--admission")
        self.assertEqual(rows, self.rows("admission.jsonl"))
        self.assertTrue((self.out / "admission.part").exists())
        self.run_cases(case, "--admission")
        self.assertEqual(rows, self.rows("admission.jsonl"))
        self.run_cases("bgp", "--admission")
        self.assertEqual(len(self.rows("admission.jsonl")), 4)
        self.assertFalse((self.out / "admission.part").exists())
        with patch.object(
            measure, "cases", return_value=[(case, {"query": "changed"})]
        ), self.assertRaisesRegex(ValueError, "original build"):
            self.run_cases(case, "--admission")

    def test_issuer_capacity_probes_keep_the_same_public_bounds(self):
        cases = dict(measure.cases())
        names = [
            "e2-ask-probe-" + label
            for label in ("rows-2x4", "rows-2x5", "records-3", "payments-6")
        ]
        for name in names:
            self.assertEqual(
                cases[name]["bounds"], cases["e2-ask-covering-clean"]["bounds"]
            )
        self.run_cases("(?:" + "|".join(names) + ")", "--admission")
        rows = {(r["case"], r["path"]): r for r in self.rows("admission.jsonl")}
        for path in ("acir", "noir"):
            self.assertEqual(rows[names[0], path]["status"], "admitted")
            for name in names[1:]:
                row = rows[name, path]
                self.assertEqual(row["status"], "refused")
                self.assertIn("capacity refusal", row["error"])

    def test_same_backend_and_plan_must_reproduce_the_key(self):
        rows = [
            dict(case=name, plan="p", path="acir", vk_sha256=name)
            for name in ["one", "two"]
        ]
        with self.assertRaisesRegex(ValueError, "verification key changed"):
            measure.evidence(rows, ["one", "two"])

    def test_padding_includes_shift_and_disabled_rows(self):
        self.assertEqual(measure.dyadic(1024 - 5), 1024)
        self.assertEqual(measure.dyadic(1024 - 4), 2048)

    def test_runtime_failure_is_retried_independently(self):
        invoke = measure.invoke

        def fail_acir(directory, cmd):
            if cmd[-1] == "acir":
                raise RuntimeError("fixture process failed")
            return invoke(directory, cmd)

        with patch.object(measure, "invoke", fail_acir), self.assertRaises(SystemExit):
            self.run_cases("bgp", "--admission")
        self.run_cases("bgp", "--admission")
        inventory = json.loads((self.out / "inventory.json").read_text())["bgp"]
        self.assertEqual(
            inventory["acir"],
            {"admitted": True, "failures": ["fixture process failed"]},
        )
        self.assertFalse(inventory["complete"])
        self.assertEqual(
            [(row["path"], row["status"]) for row in self.rows("admission.jsonl")],
            [("acir", "failed"), ("noir", "admitted"), ("acir", "admitted")],
        )


if __name__ == "__main__":
    unittest.main()
