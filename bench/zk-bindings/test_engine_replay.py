"""Pure controller/source controls; no engine, Cargo or prover processes."""
import copy
import hashlib
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

import engine_replay as replay

FUZZ = replay.ROOT / "crates/sparq-bench/src/fuzz.rs"


def generator_digest(source):
    """Hash the code that turns a seed into a graph and a query, without its comments.

    The comparators beside it can change without changing which cases a seed replays.
    The function calls in fuzz/functions.rs are not covered: this suite runs for changes
    of fuzz.rs only.
    """
    start = source.index("struct Rng(u64);")
    end = source.index("enum Form {", start)
    code = [line for line in source[start:end].splitlines()
            if line.strip() and not line.lstrip().startswith("//")]
    return hashlib.sha256("\n".join(code).encode()).hexdigest()


class EngineReplayTests(unittest.TestCase):
    def setUp(self):
        self.matrix = json.loads((replay.HERE / "engine-matrix.json").read_text())
        self.plan = replay.jobs(self.matrix)
        self.registry = replay.ROOT / "bench/differential-divergences.json"

    def record(self, job, status="agreement"):
        return {"schema": "sparq.engine-seed-replay.v1", **{k: job[k] for k in ("seed", "category", "storage")},
            "input": {"query": "ASK {}", "dataset": "", "format": "turtle", "named_graph_catalog": []},
            "observed_ntriples": [], "native_result": {"kind": "ask", "value": True},
            "reference_result": {"kind": "ask", "value": True}, "native_error": None, "reference_error": None,
            "comparison": {"status": status}, "divergence_registry": {"source": str(self.registry)},
            "proof_count": 0, "verified_proof_count": 0,
            "proof_bridge": {"status": "not-prepared", "backend": None, "authority": None,
                "public_statement_sha256": None, "private_witness_sha256": None, "reuse_allowed": False}}

    def path_record(self, seed, query, catalog, reference=None):
        job = dict(self.plan[0], category="path", seed=seed)
        record = self.record(job)
        prefix = "PREFIX ex: <http://ex/>\n"
        record["input"].update(query=prefix + query, oxigraph_query=prefix + (reference or query),
                               named_graph_catalog=catalog)
        return job, record

    def test_pre_change_path_records_without_reference(self):
        # Original v1 queries generated before the paths.rs cases existed.
        prefix = "PREFIX ex: <http://ex/>\nPREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n"
        for seed, query in ((0, "SELECT * WHERE { ?s ex:p+ ?o }"),
                            (1, "SELECT * WHERE { ?s !(ex:p|ex:age) ?o }")):
            with self.subTest(seed=seed):
                job = dict(self.plan[0], category="path", seed=seed)
                record = self.record(job)
                record["input"]["query"] = prefix + query
                self.assertEqual(replay.validate_record(job, record, self.registry), "agreement")
                record["input"]["named_graph_catalog"] = ["http://ex/routes"]
                with self.assertRaises(ValueError):
                    replay.validate_record(job, record, self.registry)

    def test_missing_reference_is_limited_to_original_default_paths(self):
        prefix = "PREFIX ex: <http://ex/>\nPREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n"
        for seed in (0, 1):
            job = dict(self.plan[0], category="path", seed=seed)
            record = self.record(job)
            for query in ("PREFIX ex: <http://ex/>\nSELECT ?s WHERE { ?s ex:p ex:n3 }",
                          prefix + "SELECT * WHERE { GRAPH ?g { ?s ex:p+ ?o } }",
                          prefix.replace("xsd:", "other:") + "SELECT * WHERE { ?s ex:p+ ?o }"):
                record["input"]["query"] = query
                with self.subTest(seed=seed, query=query), self.assertRaises(ValueError):
                    replay.validate_record(job, record, self.registry)
            record["input"].update(query=prefix + "SELECT * WHERE { ?s ex:p+ ?o }", oxigraph_query=None)
            with self.assertRaises(ValueError):
                replay.validate_record(job, record, self.registry)

    def test_named_path_queries_and_oxigraph_ground_projection(self):
        graph = "http://ex/routes"
        # Seed 9 uses a sequence expanded into two patterns in the reference.
        query = ("SELECT ?s WHERE { GRAPH <http://ex/routes> { ?s ex:p ?anchor FILTER EXISTS "
                 "{ ?s (ex:q/((!(ex:q|^ex:p))+)?) ex:n3 } } }")
        reference = ("SELECT ?s WHERE { GRAPH <http://ex/routes> { ?s ex:p ?anchor FILTER EXISTS "
                     "{ { ?s ex:q ?mid0 } { ?mid0 ((!(ex:q|^ex:p))+)? ex:n3 } } } }")
        for case in (
            self.path_record(9, query, [graph], reference),
            self.path_record(1, "SELECT ?g ?s WHERE { GRAPH ?g { ?s ex:p ex:n3 } }", [graph]),
            self.path_record(123, "SELECT ?g (1 AS ?hit) WHERE { GRAPH ?g { ex:n0 ex:p ex:n3 } }",
                             [graph], "SELECT (<http://ex/routes> AS ?g) (1 AS ?hit) WHERE "
                             "{ GRAPH <http://ex/routes> { ex:n0 ex:p ex:n3 } }"),
        ):
            self.assertEqual(replay.validate_record(*case, self.registry), "agreement")

    def test_path_scope_requires_matching_queries_and_catalog(self):
        graph = "http://ex/routes"
        named = "SELECT ?s WHERE { GRAPH <http://ex/routes> { ?s ex:p ex:n3 } }"
        default = "SELECT ?s WHERE { ?s ex:p ex:n3 }"
        for catalog in ([], [graph, graph], ["http://ex/other"], graph, None, {}, [1]):
            with self.subTest(catalog=catalog), self.assertRaises(ValueError):
                replay.validate_record(*self.path_record(9, named, catalog), self.registry)
        for native, reference in ((default, default), (default, named), (named, default),
                                  (named, named.replace("routes", "other")),
                                  (named, named.replace("<http://ex/routes>", "?g"))):
            with self.subTest(reference=reference), self.assertRaises(ValueError):
                replay.validate_record(*self.path_record(9, native, [graph], reference), self.registry)
        job, record = self.path_record(9, named, [graph])
        del record["input"]["oxigraph_query"]
        with self.assertRaises(ValueError):
            replay.validate_record(job, record, self.registry)

    def test_variable_graph_projection_must_survive_reference_expansion(self):
        native = "SELECT ?g ?s WHERE { GRAPH ?g { ?s ex:p ex:n3 } }"
        dropped = "SELECT ?s WHERE { GRAPH <http://ex/routes> { ?s ex:p ex:n3 } }"
        job, record = self.path_record(1, native, ["http://ex/routes"], dropped)
        with self.assertRaisesRegex(ValueError, "path scope differs"):
            replay.validate_record(job, record, self.registry)

    def test_all_can_select_a_named_path(self):
        # The all-category generator selects a named UNION path at seed 139.
        query = ("SELECT ?s ?o WHERE { GRAPH <http://ex/routes> { { ?anchor ex:p ?o } UNION "
                 "{ ?s (^((ex:q/ex:p))|((ex:p)?|(ex:q|!(ex:q|^ex:p)))) ?o } } }")
        reference = ("SELECT ?s ?o WHERE { GRAPH <http://ex/routes> { { ?anchor ex:p ?o } UNION "
                     "{ { { ?o ex:q ?mid0 } { ?mid0 ex:p ?s } } UNION { { ?s (ex:p)? ?o } UNION "
                     "{ { ?s ex:q ?o } UNION { { ?s !ex:q ?o } UNION { ?o !ex:p ?s } } } } } } }")
        job, record = self.path_record(139, query, ["http://ex/routes"], reference)
        job["category"] = record["category"] = "all"
        self.assertEqual(replay.validate_record(job, record, self.registry), "agreement")

    def test_only_generated_path_scope_can_name_the_routes_graph(self):
        named = "SELECT ?s WHERE { GRAPH <http://ex/routes> { ?s ex:p ex:n3 } }"
        catalog = ["http://ex/routes"]
        job, record = self.path_record(9, named, catalog)
        job["category"] = record["category"] = "bgp"
        with self.assertRaises(ValueError):
            replay.validate_record(job, record, self.registry)
        for query in (named.replace("routes", "other"),
                      named.replace("?s ex:p ex:n3", "GRAPH ?g { ?s ex:p ex:n3 }"),
                      named.replace("ex:n3 }", "ex:n3 } UNION { ?s ex:q ex:n3 }")):
            with self.subTest(query=query), self.assertRaises(ValueError):
                replay.validate_record(*self.path_record(9, query, catalog), self.registry)
        for seed in (0, 4695):
            with self.assertRaises(ValueError):
                replay.validate_record(*self.path_record(seed, named, catalog), self.registry)

    def test_default_datasets_include_graph_patterns_without_named_data(self):
        job, record = self.path_record(4, "SELECT ?s WHERE { ?s ex:p ex:n3 }", [])
        self.assertEqual(replay.validate_record(job, record, self.registry), "agreement")
        job["category"] = record["category"] = "graph"
        record["input"]["query"] = record["input"]["oxigraph_query"] = (
            "PREFIX ex: <http://ex/>\nSELECT * WHERE { GRAPH ?g { ?s ex:age ?a } }")
        self.assertEqual(replay.validate_record(job, record, self.registry), "agreement")
        record["input"]["named_graph_catalog"] = ["http://ex/routes"]
        with self.assertRaises(ValueError):
            replay.validate_record(job, record, self.registry)

    def test_exact_denominator_and_unchanged_generator(self):
        self.assertEqual(len(self.plan), self.matrix["configured_native_cells"])
        self.assertEqual(generator_digest(FUZZ.read_text()), self.matrix["generator_code_sha256"])
        self.assertEqual(replay.digest(self.registry), self.matrix["registry_sha256"])

    def test_generator_digest_follows_code_and_not_comments(self):
        source = FUZZ.read_text()
        pinned = self.matrix["generator_code_sha256"]
        for old, new in (("3 + rng.below(14)", "3 + rng.below(15)"), ("z ^ (z >> 31)", "z ^ (z >> 30)")):
            self.assertEqual(source.count(old), 1)
            self.assertNotEqual(generator_digest(source.replace(old, new)), pinned)
        self.assertEqual(generator_digest(source.replace("/// A random graph.", "/// One random graph.")), pinned)
        self.assertEqual(generator_digest(source + "fn unrelated() {}\n"), pinned)
        with self.assertRaises(ValueError):
            generator_digest(source.replace("struct Rng(u64);", "struct Random(u64);"))

    def test_absent_duplicate_and_missing_variant_fail(self):
        rows = [{"id": j["id"], "status": "agreement", "record": self.record(j)} for j in self.plan]
        self.assertTrue(replay.summarize(self.plan, rows)["complete_oracle_agreement"])
        for bad in (rows[:-1], rows + rows[:1]):
            with self.assertRaises(ValueError):
                replay.summarize(self.plan, bad)
        broken = copy.deepcopy(self.matrix)
        broken["storage"].pop()
        with self.assertRaises(ValueError):
            replay.jobs(broken)
        broken = copy.deepcopy(self.matrix)
        broken["profiles"].pop()
        with self.assertRaisesRegex(ValueError, "denominator"):
            replay.jobs(broken)

    def test_nonagreement_and_unrelated_errors_never_pass(self):
        job = self.plan[0]
        for state in replay.GAPS | {"mismatch"}:
            record = self.record(job, state)
            self.assertEqual(replay.validate_record(job, record, self.registry), state)
            self.assertFalse(replay.summarize([job], [{"id":job["id"], "status":state, "record":record}])["complete_oracle_agreement"])
        record = self.record(job)
        record["native_error"] = "parse failure is not capacity"
        self.assertEqual(replay.validate_record(job, record, self.registry), "unclassified-execution")

    def test_normalized_agreement_does_not_authorize_raw_identity_or_reuse(self):
        plan = self.plan[:2]
        rows = [{"id": j["id"], "status": "agreement", "record": self.record(j)} for j in plan]
        rows[1]["record"]["native_result"] = {"kind":"ask", "value":False}
        report = replay.summarize(plan, rows)
        self.assertFalse(report["complete_raw_identity"])
        self.assertFalse(report["proof_reuse_authorized"])
        forged = self.record(plan[0])
        forged["proof_bridge"]["reuse_allowed"] = True
        with self.assertRaisesRegex(ValueError, "proof reuse"):
            replay.validate_record(plan[0], forged, self.registry)
        forged = self.record(plan[0]); forged["proof_count"] = 1
        with self.assertRaisesRegex(ValueError, "native counted"):
            replay.validate_record(plan[0], forged, self.registry)

    def test_changed_input_is_not_variant_agreement(self):
        plan = self.plan[:2]
        rows = [{"id": j["id"], "status": "agreement", "record": self.record(j)} for j in plan]
        rows[1]["record"]["input"]["query"] = "ASK { ?s ?p ?o }"
        self.assertFalse(replay.summarize(plan, rows)["complete_oracle_agreement"])

    def test_execution_retains_partial_outcomes_without_launching_engine(self):
        matrix = copy.deepcopy(self.matrix)
        matrix.update(profiles=["shipped"], categories=["bgp"], seeds=[0], configured_native_cells=6)
        binary = Path(__file__).resolve()
        accepted = {"shipped": {"binary":str(binary), "sha256":replay.digest(binary)}}

        def fake_run(command, **kwargs):
            output = Path(command[-1]); output.mkdir()
            job = {"seed":int(command[2]), "category":command[3], "storage":command[4]}
            record = self.record(job)
            if job["storage"] == "fork":
                raise OSError("unavailable storage process")
            if job["storage"] == "compressed":
                record["comparison"] = {"status":"no-agreement", "reason":"arbitrary-window-row-choice"}
            (output / "record.json").write_text(json.dumps(record))
            (output / "query.rq").write_text(record["input"]["query"])
            (output / "data.ttl").write_text(record["input"]["dataset"])
            return SimpleNamespace(returncode=0)

        with tempfile.TemporaryDirectory() as temp, mock.patch.object(replay, "accepted_binaries", return_value=accepted), mock.patch.object(replay.subprocess, "run", side_effect=fake_run):
            output = Path(temp) / "out"
            report = replay.execute(matrix, {}, output)
            self.assertEqual(report["recorded_native_cells"], 6)
            self.assertEqual(report["comparisons"], {"agreement":4, "infrastructure":1, "no-agreement":1})
            self.assertFalse(report["complete_oracle_agreement"])
            self.assertFalse(report["complete_raw_identity"])
            self.assertEqual(len((output / "outcomes.jsonl").read_text().splitlines()), 6)


if __name__ == "__main__":
    unittest.main()
