"""Exercise the dashboard writer in a temporary repository."""

import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "bench/ingest-canonical-competitors.mjs"


def gather(row="q\t0\t4", **changes):
    return dict({"suite": "sample", "scale": "small", "iters": 2, "canonical": True,
                 "git_commit": "one", "env": {"host_class": "fixture"},
                 "engines": {"sparq": {"version": "a"}}, "statuses": {"sparq": "ok"},
                 "count_crosscheck": {"q": {"sparq": row.split("\t")[1]}},
                 "sparq_tsv": row}, **changes)


def fts(sparq, jena, eligible=True, host="one", os="linux"):
    return gather(f"q\t1\t{sparq}", suite="fts", env=dict(host=host, os=os, machine="x86"),
                  engines={"sparq": {}, "jena-text": {}}, statuses={"sparq": "ok", "jena-text": "ok"},
                  jena_text_tsv=f"q\t1\t{jena}", count_crosscheck={"q": dict(
                      sparq="1", jena_text="1", agree=True, comparative_timing_ok=eligible)})


class Ingest(unittest.TestCase):
    def ingest(self, *docs, fails=False):
        with tempfile.TemporaryDirectory(prefix="test ingest ") as tmp:
            script = Path(tmp, "scripts/bench", SCRIPT.name)
            script.parent.mkdir(parents=True)
            shutil.copyfile(SCRIPT, script)
            dest = Path(tmp, "bench/dashboard/competitors.d")
            dest.mkdir(parents=True)
            previous = dest / "old.same-box.json"
            previous.write_text("{}")
            results = Path(tmp, "raw results")
            results.mkdir()
            for i, doc in enumerate(docs):
                (results / f"{i}.json").write_text(json.dumps(doc))
            result = subprocess.run(["node", script, results], capture_output=True, text=True)
            if fails:
                self.assertNotEqual(result.returncode, 0)
                self.assertTrue(previous.exists())
                return
            self.assertEqual(result.returncode, 0, result.stderr)
            path, = dest.glob("*.same-box.json")
            return json.loads(path.read_text())

    def test_focus_rerun_does_not_replace_matrix(self):
        focus = gather(git_commit="two", gather="sparql-same-box-comparison-q08-q12b-virtuoso")
        del focus["count_crosscheck"]
        doc = self.ingest(gather(), focus, {"suite": "rsp-throughput"})
        self.assertEqual(doc["git_commit"], "one")
        self.assertEqual(doc["rows"][0]["rows"], 0)
        self.ingest(focus, fails=True)

    def test_error_then_conflict(self):
        missing = gather("q\tERROR\tsparq")
        self.ingest(missing, gather(), gather("q\t1\t2"), fails=True)
        doc = self.ingest(missing, gather(), gather("q\t0\t5"))
        self.assertEqual(doc["rows"][0]["values"]["sparq"], 4)

    def test_fts_eligibility(self):
        drift = fts(1, 2, eligible=False)
        for docs, expected in (((drift,), (None, None)), ((fts(10, 20), drift), (10, 20))):
            with self.subTest(expected=expected):
                row = self.ingest(*docs)["rows"][0]
                self.assertTrue(row["count_match"])
                self.assertEqual(row["values"], dict(zip(("sparq", "jena-text"), expected)))

    def test_fts_host_and_os(self):
        for env in (dict(host="two"), dict(os="other")):
            with self.subTest(env=env):
                self.ingest(fts(10, 20), fts(40, 5, **env), fails=True)

    def test_incompatible_runs(self):
        for changes in (dict(scale="big"), dict(iters=1), dict(canonical=False),
                        dict(git_commit="two"), dict(engines={"sparq": {"version": "b"}}),
                        dict(env={"host_class": "other"}), dict(tsv_format="ttfb")):
            with self.subTest(changes=changes):
                self.ingest(gather(), gather(**changes), fails=True)

    def test_invalid_measurements(self):
        for row in ("q\t0\t-1", "q\t0\t1oops", "q\t0\t1e999", "q\tbad\t1",
                    "q\t0\t2\t1\t3", "q\t0\t4\nq\t0\t1"):
            with self.subTest(row=row):
                self.ingest(gather(row), fails=True)

    def test_failed_and_error_cells(self):
        for doc in (gather(statuses={"sparq": "failed"}), gather("q\tERROR\t1")):
            with self.subTest(doc=doc):
                self.assertIsNone(self.ingest(doc)["rows"][0]["values"]["sparq"])

    def test_combined_disagreement(self):
        def pair(count, match):
            return gather(engines={"sparq": {}, "other": {}}, other_tsv=f"q\t{count}\t4",
                          count_crosscheck={"q": {"all_agree": match}})
        row = self.ingest(pair(1, False), pair("ERROR", True))["rows"][0]
        self.assertFalse(row["count_match"])

    def test_different_timing_basis(self):
        def mat(basis):
            return gather(engines={"nemo": {}}, nemo_tsv=f"q\t0\t3\ttimed={basis}")
        for basis, want in (("whole-process-wall(import+export-INCLUDED)", None),
                            ("nemo-self-reported-reasoning", 3)):
            self.assertEqual(self.ingest(mat(basis))["rows"][0]["values"]["nemo"], want)

    def test_missing_or_inconsistent_row(self):
        for tsv in ("", "other\t0\t1", "q\t1\t1"):
            with self.subTest(tsv=tsv):
                self.ingest(dict(gather(), sparq_tsv=tsv), fails=True)
        self.ingest(gather(), gather("q\t1\t1"), gather(statuses={"sparq": "failed"}), fails=True)

    def test_withheld_and_shared_oracle(self):
        doc = gather(engines={"sparq": {}, "jena-geosparql": {}}, jena_geosparql_tsv="q\t1\t1",
                     timings={"q": {"jena_geosparql_us": "WITHHELD(count-disagree)"}},
                     count_crosscheck={"q": {"sparq": "0", "jena-geosparql": "1", "agree": False}})
        with self.subTest("withheld"):
            row = self.ingest(doc)["rows"][0]
            self.assertEqual(row["values"], {"sparq": 4, "jena-geosparql": None})
        doc["count_crosscheck"]["indexed"] = {"sparq": "0", "sparq_oracle_workload": "q"}
        row = self.ingest(doc)["rows"][1]
        self.assertEqual(row["sparq_oracle_workload"], "q")
        self.assertIsNone(row["values"]["sparq"])

    def test_mixed_columns(self):
        self.ingest(gather(), gather("q\t0\t1\t1\t1\t1"), fails=True)

    def test_independent_minima(self):
        row = self.ingest(gather("q\t0\t4\t2\t9\t1"), gather("q\t0\t3\t3\t8\t2"))["rows"][0]
        self.assertEqual([row[key]["sparq"] for key in
                          ("values", "values_ttfb", "values_fresh", "values_fresh_ttfb")], [3, 2, 8, 1])

    def test_hdt_units_missing_values_and_minimum(self):
        def hdt(seconds, count):
            return gather(suite="hdt", sparq_metrics={"decode_s": {"value": seconds}},
                          count_agreement={"expected": count, "all_agree": True})
        self.assertIsNone(self.ingest(hdt(None, 5))["rows"][0]["values"]["sparq"])
        self.assertEqual(self.ingest(hdt(.001, 5), hdt(.002, 5))["rows"][0]["values"]["sparq"], 1000)
        self.ingest(hdt(.001, 5), hdt(.002, 6), fails=True)

    def test_update_units_and_minimum(self):
        def update(ms, count):
            return gather(suite="pss-update-parity", latency_ms={"sparq": {"p99": ms}},
                          count_crosscheck={"sparq": count})
        self.assertEqual(self.ingest(update(1.5, 3), update(2, 3))["rows"][0]["values"]["sparq"], 1500)
        self.ingest(update(1, 3), update(2, 4), fails=True)


if __name__ == "__main__":
    unittest.main()
