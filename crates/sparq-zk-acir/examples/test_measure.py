"""Run with the same release example, Python dependencies and pins as measure.py."""

import base64
import gzip
import json
import multiprocessing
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

    def test_opcode_count_can_exceed_the_unpacker_buffer(self):
        ops = [{"AssertZero": []}, {"BlackBoxFuncCall": {"RANGE": []}}] * 100
        raw = b"\x03" + measure.msgpack.packb([[["main", 0, ops]], []])
        artifact = self.out / "large.json"
        artifact.write_text(
            json.dumps({"bytecode": base64.b64encode(gzip.compress(raw)).decode()})
        )
        unpack = measure.msgpack.Unpacker

        def bounded(*args, **kwargs):
            return unpack(*args, **dict(kwargs, max_buffer_size=128))

        with patch.object(measure.msgpack, "Unpacker", bounded):
            self.assertEqual(
                measure.opcodes(artifact), {"AssertZero": 100, "RANGE": 100}
            )

    def test_resume_proves_again_across_a_commit_with_the_same_build(self):
        case = "authenticated-smoke"
        options = ("--path", "acir", "--reps")
        self.run_cases(case, *options, "1")
        before = measure.facts()
        after = dict(before, git="f" * 40)
        with patch.object(measure, "facts", return_value=after):
            self.run_cases(case, *options, "2")
        self.run_cases(case, "--report")
        first, second = self.rows("raw.jsonl")
        self.assertEqual([first["git"], second["git"]], [before["git"], after["git"]])
        self.assertEqual([first["rep"], second["rep"]], [1, 2])
        self.assertTrue(first["verified"] and second["verified"])
        self.assertEqual(first["build_sha256"], second["build_sha256"])
        (group,) = json.loads((self.out / "summary.json").read_text())
        self.assertEqual(group["build_sha256"], first["build_sha256"])
        self.assertEqual(group["repetitions"], 2)
        self.assertCountEqual(
            group["invocation_commits"], [before["git"], after["git"]]
        )

    def test_overlapping_resumes_leave_one_reportable_repetition(self):
        case = "authenticated-smoke"
        options = ("--path", "acir", "--reps", "1")
        sample = {
            "path": "acir",
            "verified": True,
            "plan": "p",
            "statement_sha256": "s",
            "opcodes": {},
            "circuit_size": 1,
            "dyadic": 1,
            "proof_bytes": 1,
            "vk_bytes": 1,
            "peak_rss_kib": 1,
            "generate_s": 0,
            "gates_s": 0,
            "compile_s": 0,
            "witness_s": 0,
            "write_vk_s": 0,
            "prove_s": 0,
            "verify_s": 0,
        }

        def compete():
            for args in [options, ("--report",)]:
                with self.assertRaisesRegex(SystemExit, "campaign directory is busy"):
                    self.run_cases(case, *args)

        def overlap(*_):
            # The first invocation has loaded the empty checkpoint but hasn't
            # appended its result. Run a second driver in exactly that interval.
            with patch.object(measure, "attempt", return_value=sample):
                other = multiprocessing.get_context("fork").Process(target=compete)
                other.start()
                other.join(timeout=15)
                if other.is_alive():
                    other.kill()
                    other.join()
                self.assertEqual(other.exitcode, 0)
            return sample

        with patch.object(measure, "BIN", Path(__file__)):
            with patch.object(measure, "attempt", side_effect=overlap) as attempt:
                self.run_cases(case, *options)
                self.run_cases(case, *options)
                attempt.assert_called_once()
            self.run_cases(case, "--report")
        (row,) = self.rows("raw.jsonl")
        self.assertEqual((row["case"], row["path"], row["rep"]), (case, "acir", 1))
        inventory = json.loads((self.out / "inventory.json").read_text())
        self.assertEqual(inventory[case]["acir"]["verified_reps"], [1])

    def test_incompatible_resume_stops_before_attempt_or_append(self):
        self.run_cases("bgp", "--admission")
        path = self.out / "admission.jsonl"
        original = path.read_bytes()
        changed = dict(measure.cases())
        changed["bgp"] = "authenticated-smoke"
        for change, reason in [
            (
                patch.object(measure, "cases", return_value=changed.items()),
                "build_sha256",
            ),
            (patch.object(measure, "noir_sources", return_value={}), "build_sha256"),
            (patch.object(measure, "BIN", Path(__file__)), "build_sha256"),
            (
                patch.object(
                    measure, "facts", return_value=dict(measure.facts(), cpu="other")
                ),
                "cpu",
            ),
        ]:
            with self.subTest(reason=reason), change, patch.object(
                measure, "attempt", return_value=dict(path="acir", status="admitted")
            ) as attempt:
                with self.assertRaisesRegex(ValueError, f"incompatible {reason}"):
                    self.run_cases("ask-true", "--admission")
                attempt.assert_not_called()
                self.assertEqual(path.read_bytes(), original)

    def test_noir_identity_follows_a_transitive_source_change(self):
        core = self.out / "zk/noir-query/core"
        dep = self.out / "zk/lib"
        for directory in (core, dep):
            (directory / "src").mkdir(parents=True)
            (directory / "Nargo.toml").write_text("")
        (core / "Nargo.toml").write_text('[dependencies]\nlib = { path = "../../lib" }')
        source = dep / "src/lib.nr"
        source.write_text("pub global LIMIT: u32 = 1;")
        with patch.object(measure, "ROOT", self.out):
            before = measure.noir_sources()
            source.write_text("pub global LIMIT: u32 = 2;")
            self.assertNotEqual(measure.noir_sources(), before)

    def test_checkpoint_rejects_changes_during_an_attempt(self):
        self.run_cases("bgp", "--path", "acir", "--admission")
        path = self.out / "admission.jsonl"
        original = path.read_bytes()
        sources = measure.noir_sources()
        with patch.object(measure, "noir_sources", side_effect=[sources, {}]):
            with self.assertRaisesRegex(ValueError, "build changed during measurement"):
                self.run_cases("bgp", "--admission")
        bad = dict(path="noir", plan="different", status="admitted")
        with patch.object(measure, "attempt", return_value=bad):
            with self.assertRaisesRegex(ValueError, "plan mismatch"):
                self.run_cases("bgp", "--admission")
        self.assertEqual(path.read_bytes(), original)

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
        rows[0]["opcodes"] = {"AssertZero": 1}
        rows[1].update(circuit_size=1, opcodes={"RANGE": 1})
        with self.assertRaisesRegex(ValueError, "opcodes changed"):
            entry()
        rows[1]["opcodes"] = {"AssertZero": 1}
        rows[1]["circuit_size"] = 2
        with self.assertRaisesRegex(ValueError, "circuit size changed"):
            entry()
        rows[1]["circuit_size"] = 1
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
