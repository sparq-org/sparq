"""Run with the same release example, Python dependencies and pins as measure.py."""

import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import measure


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
        case = "corpus-aggregate-average-value"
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
        self.assertIn("ACIR aggregate", direct["error"])
        self.assertEqual((noir["path"], noir["status"]), ("noir", "admitted"))
        self.assertEqual(noir["plan"], baseline["plan"])

    def test_completion_requires_matching_repetitions_controls_and_attribution(self):
        rows = [
            dict(
                case="a",
                path=path,
                rep=i,
                verified=True,
                plan="p",
                statement_sha256="s",
            )
            for path in ("acir", "noir")
            for i in range(1, 6)
        ]

        def entry():
            return measure.evidence(rows, ["a"])["a"]

        self.assertFalse(entry()["paired"])
        for row in (rows[0], rows[5]):
            row["controls"] = ["table", "result", "request_digest", "credential"]
        self.assertTrue(entry()["paired"])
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
