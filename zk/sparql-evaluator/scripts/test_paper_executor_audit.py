"""Synthetic schema fixtures; no measured results are retained here."""
import copy
import gzip
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from paper_executor_audit import load, validate_record


def record(merkle=False, hidden=True, proof=False, compact=False):
    value = dict(
        schema="sparq.zk-paper-sweep.v2", n=1,
        suite="eddsa-sha256-merkle-2026" if merkle else "eddsa-rdfc-2022",
        mode="hidden" if hidden else "revealed",
        issuer_sign_ns=[100], issuer_signature_primitive_ns=[20],
        issuer_merkle_tree_ns=[30 if merkle else None],
        credential_bytes=[1000], credential_encoded_bytes=[2000],
        credential_encoding="serde-json-signed-credential-v1",
        presentation_encoding="serde-json-answer-presentation-v1",
        verifier_split_status="measured" if proof else "not_measured_no_receipt",
    )
    if proof:
        value["proofs"] = [dict(
            verify_ns=100, verifier_receipt_ns=40, verifier_request_ns=10,
            verifier_signature_ns=None if hidden else 20,
            verifier_stages_ns=50 if hidden else 70,
            presentation_bytes=1000, presentation_encoded_bytes=2000,
        )]
    if compact:
        value["schema"] = "sparq.zk-paper-sweep.v3"
        value["credential_compact_encoding"] = "bincode-1.3.3-fixint-le-v1"
        value["presentation_compact_encoding"] = "bincode-1.3.3-fixint-le-v1"
        value["credential_bincode_bytes"] = [1200]
        if proof:
            value["proofs"][0]["presentation_bincode_bytes"] = 800
    return value


class PaperSchemaTests(unittest.TestCase):
    def test_old_and_new_records_remain_readable(self):
        records = [{"id": "legacy"}, {"schema": "sparq.zk-paper-sweep.v1"}]
        records += [record(m, h, p, c) for m in (False, True) for h in (False, True) for p in (False, True) for c in (False, True)]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "records.jsonl.gz"
            with gzip.open(path, "wt") as out:
                out.write("\n".join(map(json.dumps, records)))
            self.assertEqual(load(path)[1], records)

    def test_compact_carrier_fields_are_required_only_in_new_records(self):
        for field, bad in [("credential_compact_encoding", "json"), ("presentation_compact_encoding", "json"),
                           ("credential_bincode_bytes", []), ("credential_bincode_bytes", [0])]:
            changed = record(compact=True)
            changed[field] = bad
            with self.subTest(field=field, bad=bad), self.assertRaises(ValueError):
                validate_record(changed)
        changed = record(compact=True, proof=True)
        changed["proofs"][0]["presentation_bincode_bytes"] = 0
        with self.assertRaises(ValueError):
            validate_record(changed)

    def test_audit_counts_detached_signature_samples(self):
        rows = []
        for hidden in (False, True):
            row = record(hidden=hidden, compact=True)
            row.update(
                set="main", id="fixture", statements_per_credential=1, admitted=True,
                query_profile="accepted",
                execution=dict(user_cycles=1, padded_cycles=1, segments=1),
                native_evaluate_runs=[dict(total_ns=5, phase_ns={"Query": 3},
                                           detached_signature_ns=None if hidden else 7)],
            )
            rows.append(row)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "records.jsonl.gz"
            with gzip.open(path, "wt") as handle:
                handle.write("\n".join(map(json.dumps, rows)))
            run = subprocess.run(
                [sys.executable, Path(__file__).with_name("paper_executor_audit.py"),
                 path, "source", "image", "phase-image", "executor"],
                capture_output=True, text=True, check=False,
            )
        self.assertEqual(run.returncode, 0, run.stderr)
        configurations = json.loads(run.stdout)["configurations"]
        self.assertEqual(
            {c["signature_mode"]: c["native_detached_signature_samples"] for c in configurations},
            {"hidden": 0, "revealed": 1},
        )
        for row, bad in zip(rows, (None, 7), strict=True):
            row["native_evaluate_runs"][0]["detached_signature_ns"] = bad
            with self.assertRaisesRegex(ValueError, "detached signature phase"):
                validate_record(row)

    def test_v6_requires_actual_admission_and_checked_execution(self):
        row = record(compact=True)
        row.update(relation_version=6, wire_version=5, admitted=True, query_profile="accepted",
                   status="executed", answer_matches=True, result={"boolean": False},
                   expected_answer={"boolean": False}, execution=dict(relation_version=6, wire_version=5))
        validate_record(row)
        for field, bad in [("wire_version", 6), ("mode", "unknown"), ("status", "skipped"),
                           ("query_profile", "refused"), ("guest_aborted", True),
                           ("answer_matches", False), ("result", {"boolean": True})]:
            with self.subTest(field=field), self.assertRaises(ValueError):
                validate_record(row | {field: bad})
        refused = row | dict(admitted=False, status="refused", rejection="profile")
        with self.assertRaises(ValueError):
            validate_record(refused)
        del refused["execution"]
        validate_record(refused)

    def test_incomplete_or_overlapping_measurements_are_rejected(self):
        original = record(merkle=True, hidden=False, proof=True)
        changes = [
            ("schema", "future"), ("issuer_signature_primitive_ns", []),
            ("issuer_merkle_tree_ns", [None]), ("issuer_sign_ns", [0]),
            ("credential_encoded_bytes", [1000]), ("credential_encoding", "components"),
            ("presentation_encoding", "components"), ("verifier_split_status", "not_measured_no_receipt"),
        ]
        for field, bad in changes:
            with self.subTest(field=field), self.assertRaises(ValueError):
                changed = copy.deepcopy(original)
                changed[field] = bad
                validate_record(changed)
        for field, bad in [("verifier_signature_ns", None), ("verifier_receipt_ns", 100),
                           ("verifier_request_ns", -1), ("verifier_stages_ns", 0),
                           ("verify_ns", 0), ("presentation_encoded_bytes", 1000)]:
            with self.subTest(field=field), self.assertRaises(ValueError):
                changed = copy.deepcopy(original)
                changed["proofs"][0][field] = bad
                validate_record(changed)
        changed = record(hidden=True, proof=True)
        changed["proofs"][0]["verifier_signature_ns"] = 0
        with self.assertRaises(ValueError):
            validate_record(changed)
        changed = record()
        changed["issuer_merkle_tree_ns"] = [0]
        with self.assertRaises(ValueError):
            validate_record(changed)


if __name__ == "__main__":
    unittest.main()
