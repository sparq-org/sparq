import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parent
SWEEP = ROOT.parent / "fixtures/paper/sweep.json"
ARCHIVE = ROOT.parents[2] / "research/zk-paper-evidence"
CASE_IDS = {"form-describe", "probe-graph", "probe-from", "probe-from-named"}
HISTORICAL = "c35f5e4b74169aa51b244b8feecb0c8e746296a6aa052be8c58f0190b1b10b11"
CURRENT = "a" * 64


def records(digest, blank_nodes, version=None):
    queries = {case["id"]: case["query"] for case in json.loads(SWEEP.read_text())["cases"]}
    for case in sorted(CASE_IDS):
        admitted = version is None or case == "probe-graph"
        record = {
            "id": case,
            "set": "sweep",
            "suite": "eddsa-rdfc-2022",
            "mode": "hidden",
            "n": 1,
            "statements_per_credential": 32,
            "credential_blank_nodes": blank_nodes,
            "artifact_sha256": digest,
            "admitted": admitted,
            "query_profile": "accepted" if case == "probe-graph" else "profile rejection",
        }
        if version is not None:
            record["relation_version"] = version
            record["wire_version"] = 5
            record["query"] = queries[case]
        if admitted:
            execution = {"artifact_sha256": digest, "user_cycles": 1}
            if version is not None:
                execution["relation_version"] = version
                execution["wire_version"] = 5
                record["status"] = "executed"
                record["answer_matches"] = True
                record["result"] = record["expected_answer"] = {"variables": ["s"], "rows": [["<urn:example>"]]}
            record["execution"] = execution
        else:
            record["guest_aborted"] = True
            record["status"] = "refused"
            record["rejection"] = "profile rejection"
        yield record


class AuthenticatedRdfCoverageTests(unittest.TestCase):
    def run_generator(self, *args):
        return subprocess.run(
            [sys.executable, ROOT / "authenticated_rdf_coverage.py", *args],
            capture_output=True,
            text=True,
            check=False,
        )

    def generate(self, data, blank_free):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            cases = json.loads(SWEEP.read_text())["cases"]
            sweep = directory / "cases.json"
            sweep.write_text(json.dumps({"cases": [c for c in cases if c["id"] in CASE_IDS]}))
            inputs = [directory / "claims.jsonl", directory / "blank-free.jsonl"]
            for path, rows in zip(inputs, [data, blank_free], strict=True):
                path.write_text("".join(json.dumps(row) + "\n" for row in rows))
            return self.run_generator(sweep, *inputs)

    def test_audited_archive_requires_the_complete_stream_hash_and_known_image(self):
        audit_path = ARCHIVE / "paper-executor-sweep-audit.json"
        stream = ARCHIVE / "paper-executor-sweep-records.jsonl.gz"
        audit = json.loads(audit_path.read_text())
        run = self.run_generator("--audit", audit_path, SWEEP, stream)
        self.assertEqual(run.returncode, 0, run.stderr)
        manifest = json.loads(run.stdout)
        self.assertEqual(manifest["evidence"]["guest_image_id"], audit["guest_image_id"])
        self.assertEqual(manifest["evidence"]["records_sha256"], audit["records_sha256"])
        self.assertEqual(manifest["evidence"]["relation_version"], 5)
        self.assertNotIn("artifact_sha256", manifest["evidence"])
        features = {feature["id"]: feature for feature in manifest["features"]}
        self.assertEqual(len(features), 52)
        self.assertIn("no named graphs", features["probe-graph"]["note"])
        self.assertNotIn("blank_node_free_data", features["probe-graph"])

        other_stream = ARCHIVE / "paper-executor-sweep-reruns.jsonl.gz"
        run = self.run_generator("--audit", audit_path, SWEEP, other_stream)
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("SHA-256 does not match", run.stderr)
        self.assertEqual(run.stdout, "")

        with tempfile.TemporaryDirectory() as directory:
            changed = Path(directory) / "audit.json"
            changed.write_text(json.dumps({
                "schema": audit["schema"],
                "records_sha256": audit["records_sha256"],
                "guest_image_id": "0" * 64,
            }))
            run = self.run_generator("--audit", changed, SWEEP, stream)
            self.assertNotEqual(run.returncode, 0)
            self.assertIn("unrecognized historical sweep image", run.stderr)
            self.assertEqual(run.stdout, "")

    def test_current_records_require_artifact_hashes(self):
        for execution, error in [
            (False, "missing or invalid artifact SHA-256"),
            (True, "execution artifact differs from record artifact"),
        ]:
            with self.subTest(execution=execution):
                changed = list(records(CURRENT, True, 6))
                admitted = next(row for row in changed if row["admitted"])
                del (admitted["execution"] if execution else admitted)["artifact_sha256"]
                run = self.generate(changed, records(CURRENT, False, 6))
                self.assertNotEqual(run.returncode, 0)
                self.assertIn(error, run.stderr)
                self.assertEqual(run.stdout, "")

    def test_historical_and_current_artifacts_describe_their_own_profiles(self):
        for digest, version in [(HISTORICAL, None), (CURRENT, 6)]:
            with self.subTest(version=version):
                run = self.generate(records(digest, True, version), records(digest, False, version))
                self.assertEqual(run.returncode, 0, run.stderr)
                manifest = json.loads(run.stdout)
                self.assertEqual(manifest["evidence"]["artifact_sha256"], digest)
                self.assertEqual(manifest["evidence"]["relation_version"], version or 5)
                features = {feature["id"]: feature for feature in manifest["features"]}
                if version is None:
                    self.assertIn("no named graphs", features["probe-graph"]["note"])
                    state = "guest_executed"
                else:
                    self.assertIn("each named graph", features["probe-graph"]["note"])
                    conditions = " ".join(manifest["conditions"])
                    for phrase in ["vcq:verifiedIssuers", "RDF merge", "SPARQL 1.2",
                                   "without GRAPH", "MINUS inside EXISTS", "GROUP_CONCAT"]:
                        self.assertIn(phrase, conditions)
                    self.assertEqual(manifest["evidence"]["wire_version"], 5)
                    state = "rejected_in_guest"
                for case in CASE_IDS - {"probe-graph"}:
                    self.assertEqual(features[case]["with_blank_node_data"], state)
                    if version == 6:
                        self.assertIn("host and guest reject", features[case]["note"])

    def test_rejects_stale_wire_version_and_conflicting_success(self):
        for field, value in [
            ("wire_version", 6), ("answer_matches", False), ("guest_aborted", True),
            ("query_profile", "EXISTS with GRAPH is not admitted"),
            ("query", "ASK {}"), ("status", "skipped"), ("result", {"boolean": False}),
        ]:
            with self.subTest(field=field):
                rows = list(records(CURRENT, True, 6))
                next(row for row in rows if row["admitted"])[field] = value
                run = self.generate(rows, records(CURRENT, False, 6))
                self.assertNotEqual(run.returncode, 0)
                self.assertEqual(run.stdout, "")

    def test_rejects_mixed_artifacts_even_if_the_versions_match(self):
        for digest, version in [(HISTORICAL, None), ("b" * 64, 6)]:
            with self.subTest(version=version):
                run = self.generate(records(CURRENT, True, 6), records(digest, False, version))
                self.assertNotEqual(run.returncode, 0)
                self.assertIn("one guest artifact", run.stderr)
                self.assertEqual(run.stdout, "")

    def test_rejects_an_unidentified_historical_artifact_or_inconsistent_execution(self):
        run = self.generate(records(CURRENT, True), records(CURRENT, False))
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("unrecognized relation version", run.stderr)
        for field, value in [("artifact_sha256", "b" * 64), ("relation_version", 5)]:
            with self.subTest(field=field):
                changed = list(records(CURRENT, True, 6))
                next(row for row in changed if row["admitted"])["execution"][field] = value
                run = self.generate(changed, records(CURRENT, False, 6))
                self.assertNotEqual(run.returncode, 0)
                self.assertIn("execution ", run.stderr)


if __name__ == "__main__":
    unittest.main()
