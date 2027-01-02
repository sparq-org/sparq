"""Run the shell gates with small, local substitutes for generators and binaries."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

BENCH = Path(__file__).resolve().parents[2] / "bench"


def stub(path, body):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/bin/bash\n" + body + "\n")
    path.chmod(0o755)


class RunnerRows(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.cli = self.root / "target/release/sparq-cli"
        self.env = dict(os.environ, PATH=f"{self.root}:{os.environ['PATH']}",
                        CLI=str(self.cli), SPARQ_CLI=str(self.cli), LUBM_CACHE=tmp.name,
                        RSP_REPLAY_BIN=str(self.root / "replay"), ONTOP_RESULTS="")
        (self.root / "data").write_text("fixture\n")
        stub(self.cli, 'printf "%s" "$ROWS"')

    def prepare(self, suite, expected, binary="CLI"):
        self.suite = self.root / "bench" / suite
        self.suite.mkdir(parents=True)
        shutil.copy(BENCH / suite / "run.sh", self.suite)
        name = "expected-rows.tsv" if suite in ("lubm", "bsbm", "watdiv") else "expected.tsv"
        (self.suite / name).write_text(expected)
        stub(self.suite / "gen.sh", 'printf "data\\ndata\\n"; exit "${GEN_RC:-0}"')
        if suite in ("bsbm", "watdiv", "geo", "deep-taxonomy", "owl-sameas"):
            stub(self.suite / "gen.sh", "echo data")
        self.env[binary] = str(self.cli)

    def invoke(self, rows="", *args, **env):
        return subprocess.run(["bash", self.suite / "run.sh", *args], cwd=self.root,
                              env=dict(self.env, ROWS=rows, **env), capture_output=True,
                              text=True, timeout=10)

    def good(self, result):
        self.assertEqual(result.returncode, 0, result.stderr)

    def bad(self, result):
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertEqual(result.stdout, "")

    def test_bsbm_and_watdiv_extra(self):
        for suite in ("bsbm", "watdiv"):
            self.prepare(suite, "# queries\nq1\t1\n")
            row = "q1\t1\t2\n"
            self.good(self.invoke(row))
            for extra in ("other\tERROR\tfailed\n", "other\t0\t2\n", row):
                with self.subTest(suite=suite, extra=extra):
                    result = self.invoke(row + extra)
                    self.bad(result)
                    if suite == "bsbm" and "ERROR" in extra:
                        self.assertIn("returned ERROR", result.stderr)

    def test_watdiv_smoke_failure(self):
        self.prepare("watdiv", "q1\t1\n")
        stub(self.cli, 'printf "%s" "$ROWS"; [[ "$6" != "$FAIL" ]]')
        for mode in ("materialize", "json"):
            with self.subTest(mode=mode):
                self.bad(self.invoke("q1\t1\t2\n", FAIL=mode))

    def test_watdiv_smoke_rows(self):
        self.prepare("watdiv", "q1\t1\n")
        stub(self.cli, """if [[ "$6" == json ]]; then printf "%s" "$SMOKE"
        else printf "%s" "$ROWS"; fi""")
        for smoke in ("q1\tERROR\tfailed\n", ""):
            with self.subTest(smoke=smoke):
                self.bad(self.invoke("q1\t1\t2\n", SMOKE=smoke))

    def test_lubm_tiers(self):
        self.prepare("lubm", "# tiers\nq01\t1\textensional\nq04\t2\tentailed\n")
        stub(self.cli, '''case "$4" in
            *-extensional) printf "%s" "$ROWS" ;;
            *-entailed) printf "%s" "$OTHER" ;;
        esac''')
        a, b = "q01\t1\t2\n", "q04\t2\t2\n"
        self.good(self.invoke(a, OTHER=b))
        for ext, ent in (("", b), (a, ""), (a + a, b), (b, a)):
            with self.subTest(ext=ext, ent=ent):
                self.bad(self.invoke(ext, OTHER=ent))
        self.bad(self.invoke(a, OTHER=b, GEN_RC="4"))

    def test_duplicate_workloads(self):
        for suite, binary in (("fts", "BENCH_TEXT"), ("geo", "BENCH_GEO"),
                              ("hdt", "HDT_BIN"), ("shacl", "BENCH_SHACL"),
                              ("vector", "BENCH_VECTORS")):
            names = ["a_rows", "b_rows"]
            unit = "count" if suite == "hdt" else "2"
            fields, value = ("0\t1\t3", "1\t2\t0\t3\t2") if suite == "shacl" else ("1", f"1\t{unit}")
            self.prepare(suite, "".join(f"{n}\t{fields}\n" for n in names), binary)
            a, b = (f"{n}\t{value}\n" for n in names)
            advisory = "speed\t1\ts\n" if suite == "hdt" else ""
            result = self.invoke(a + b + advisory)
            self.good(result)
            self.assertEqual(result.stdout, (a + b + advisory).replace("\t0\t3\t2\n", "\n"))
            for case, rows in (("replaced", a + a), ("extra", a + b + b),
                               ("empty count", a + b.replace("\t1", "\t", 1)),
                               ("missing value", a + b.split("\t")[0] + "\t\t1\n"),
                               ("wrong", a + b.replace("\t1", "\t0", 1))):
                with self.subTest(suite=suite, case=case):
                    self.bad(self.invoke(rows))
            if suite in ("fts", "shacl", "vector"):
                with self.subTest(suite=suite, case="generator"):
                    self.bad(self.invoke(a + b, GEN_RC="4"))

    def test_vector_deficit(self):
        self.prepare("vector", "hnsw_recall_at10\t1\n", "BENCH_VECTORS")
        self.good(self.invoke("hnsw_recall_at10\t2\t1\n"))
        self.bad(self.invoke("hnsw_recall_at10\tERROR\t1\n"))

    def test_nlq_and_solid_duplicates(self):
        for suite, expected, output in (
            ("nlq", "nlq_synth_triples\t3\nnlq_prompt_chars\t4\nnlq_ask_repairs\t0\nnlq_ask_result_rows\t1\n",
             "synthetic graph: 1 entities, 3 triples\nprompt: 4 chars\nanswered in 0 repair round(s); result rows = 1\n"),
            ("solid", "solid_wac_named_graphs\t1\nsolid_wac_quads\t2\nsolid_wac_auth_triples\t3\n"
             "solid_acp_auth_triples\t4\nsolid_alice_readable_graphs\t1\n"
             "solid_full_dataset_rows\t2\nsolid_authorized_rows\t1\n",
             "WAC fixture: 1 named graphs, 2 quads\nauth view: 3 triples\nauth view: 4 triples\n"
             "alice readable graphs: 1\n    rows: 2\n    rows: 1 (authorized subset)\n"),
        ):
            self.prepare(suite, expected, suite.upper() + "_BIN")
            self.good(self.invoke(output))
            for extra in output.splitlines()[:3]:
                with self.subTest(extra=extra):
                    self.bad(self.invoke(output + extra + "\n"))

    def test_shacl_generator(self):
        self.prepare("shacl", "a\t0\t1\t3\n", "BENCH_SHACL")
        stub(self.root / "bench/lubm/gen.sh", 'echo data; exit 4')
        shutil.copy(BENCH / "shacl/gen.sh", self.suite)
        self.bad(self.invoke("a\t1\t2\t0\t3\t2\n"))

    def test_jsonld_counts(self):
        self.prepare("jsonld", "".join(f"{n}_a\t1\n{n}_b\t1\n" for n in
                                      ("wdc-product", "people-graph", "context-heavy")), "BENCH_JSONLD")
        shutil.copy(BENCH / "jsonld" / "corpus.py", self.suite)
        stub(self.cli, '''case "$1" in
            equal) if [[ "$2" == */expected/* ]]; then exit "${NEGATIVE:-1}"; fi ;;
            counts) printf "%s" "$ROWS"; exit "${RC:-0}" ;;
            agree)
                # In the runner's self-test only the first pair shares a predicate.
                [[ "$2" == datasets && -s "$3" && -s "$4" ]] || exit 2
                paste "$3" "$4" | awk -F '\t' '$1 !~ /"urn:p"/ || $2 !~ /<urn:p>/ {print NR - 1}'
                ;;
        esac''')
        rows = "a\t1\nb\t1\n"
        self.good(self.invoke(rows, "--smoke"))
        with self.subTest(case="negative check"):
            self.bad(self.invoke(rows, "--smoke", NEGATIVE="2"))
        for data, rc in ((rows.replace("b", "a"), "0"), (rows, "4")):
            with self.subTest(data=data, rc=rc):
                self.bad(self.invoke(data, "--smoke", RC=rc))

    def test_membership(self):
        for suite in ("deep-taxonomy", "owl-sameas"):
            self.prepare(suite, "1\t2\t1\n")
            self.env.update(DEEPTAX_DEPTHS="1", SAMEAS_TIERS="1",
                            DEEPTAX_CACHE=str(self.root), SAMEAS_CACHE=str(self.root))
            (self.suite / "query.rq").touch()
            stub(self.cli, '''if [[ "$1" == reason ]]; then
                echo "2 triples after $4 reasoning in 1s" >&2
            else
                printf "%s" "$ROWS"; exit "$RC"
            fi''')
            row = "q_membership\t1\t2\n"
            self.good(self.invoke(row, RC="0"))
            for data, rc in ((row, "4"), (row + row, "0"), (row.replace("\t1", "\t3"), "0")):
                with self.subTest(suite=suite, data=data, rc=rc):
                    self.bad(self.invoke(data, RC=rc))

    def test_ql_duplicates(self):
        self.prepare("reason-ql-e2e", "case\tanswers\na\t1\n")
        stub(self.root / "cargo", 'printf "%s" "$ROWS"')
        row = "a\t1\t2\t3\n"
        data = "case\tanswers\trewrite\ttotal\n" + row
        peer = self.root / "ontop"
        self.good(self.invoke(data, "--smoke"))
        peer.write_text("case\tanswers\tend_to_end_ms\na\t1\t3\n")
        self.good(self.invoke(data, "--smoke", ONTOP_RESULTS=str(peer)))
        with self.subTest(case="unexpected first row"):
            self.bad(self.invoke("unknown\t1\t2\t3\n" + row, "--smoke"))
        for ours in (True, False):
            with self.subTest(ours=ours):
                peer.write_text("case\tanswers\tend_to_end_ms\n" + "a\t1\t3\n" * (1 if ours else 2))
                self.bad(self.invoke(data + row if ours else data, "--smoke", ONTOP_RESULTS=str(peer)))


if __name__ == "__main__":
    unittest.main()
