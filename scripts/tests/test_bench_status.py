"""Exercise runner failures with local files and stand-in commands."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

BENCH = Path(__file__).resolve().parents[2] / "bench"


class RunnerStatus(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.env = dict(os.environ, PATH=f"{self.root}:{os.environ['PATH']}", HOME=tmp.name)

    def write(self, name, body):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body)
        return path

    def stub(self, name, body):
        path = self.write(name, "#!/bin/bash\n" + body + "\n")
        path.chmod(0o755)
        return str(path)

    def copy(self, name):
        return self.write("bench/" + name, (BENCH / name).read_text())

    def invoke(self, script, *args, **env):
        return subprocess.run(["bash", script, *args], cwd=self.root, env=dict(self.env, **env),
                              capture_output=True, text=True, timeout=8)

    def test_python_coverage(self):
        runner = self.copy("python/run.sh")
        self.stub("bench/sp2b/gen.sh", "echo data")
        for name in ("a", "b"):
            self.write(f"bench/sp2b/queries/{name}.rq", "SELECT * WHERE {}")
        self.write("scripts/bench-adapters/python_rdf_adapter.py", """
import os, sys
if "--compare" in sys.argv:
    print("comparison")
    sys.exit(int(os.environ["COMPARE_RC"]))
engine = sys.argv[sys.argv.index("--engine") + 1]
with open(sys.argv[sys.argv.index("--json") + 1], "w") as out:
    out.write(os.environ[engine])
""")
        py = self.stub("py", f'''if [[ "$1" == -c ]]; then
    [[ "$2" != "import rdflib" ]]
else
    exec "{sys.executable}" "$@"
fi''')
        cli = self.stub("cli", 'printf "%s" "$native" > "${!#}"')
        out = self.root / "bench/competitor-results"

        def document(engine, names):
            rows = None if names == "null" else 0
            results = {"queries": [{"name": n, "rows": rows, "min_micros": 1}
                                   for n in ("ab" if names == "null" else names)]}
            return json.dumps(results if engine == "native" else {"engine": engine, "results": results})

        for engine, names, rc in (("pyoxigraph", "a", "0"), ("native", "a", "0"),
                                  ("sparq", "aa", "0"), ("sparq", "ac", "0"), ("native", "null", "0"), ("sparq", "ab", "1"), ("sparq", "ab", "0")):
            with self.subTest(engine=engine, names=names, rc=rc):
                if out.is_dir():
                    for path in out.glob("*.json"):
                        path.unlink()
                docs = {e: document(e, names if engine == e else "ab")
                        for e in ("sparq", "pyoxigraph", "native")}
                proc = self.invoke(runner, "--smoke", PYBENCH_PYTHON=py, CLI=cli,
                                   QUERIES="a b", COMPARE_RC=rc, **docs)
                if names == "ab" and rc == "0":
                    self.assertEqual(proc.returncode, 0, proc.stderr)
                    self.assertEqual(len(list(out.glob("*.json"))), 3)
                    self.assertIn("comparison", proc.stdout)
                else:
                    self.assertNotEqual(proc.returncode, 0, proc.stdout)
                    self.assertEqual(list(out.glob("*.json")), [])
                    self.assertNotIn("comparison", proc.stdout)

    def test_download(self):
        # Exercise the driver setup and wait, omitting machine provisioning and builds.
        source = (BENCH / "wikidata-8b/scripts/remote-8b.sh").read_text()
        script = (source[:source.index('step "re-arm')] +
                  source[source.index('step "verify dump'):source.index('step "rust + clone')] +
                  source[source.index('step "wait for download'):source.index('step "recompress')])
        driver = self.write("driver", script)
        self.stub("sleep", ":")
        self.stub("curl", '''if [[ "$1" == -sI ]]; then echo "Content-Length: 2"; exit; fi
printf "%s" "$PART" > part00000
exit "$RC"''')
        for data, rc in (("x", "0"), ("xx", "1"), ("xx", "0")):
            with self.subTest(data=data, rc=rc):
                home = self.root / (data + rc)
                proc = self.invoke(driver, "rev", "1", "1", "1", "1", "1", "1", "dummy", "1",
                                   HOME=str(home), PART=data, RC=rc, DRY_RUN="0")
                if data == "xx" and rc == "0":
                    self.assertEqual(proc.returncode, 0, proc.stdout)
                else:
                    self.assertNotEqual(proc.returncode, 0, proc.stdout)
                    self.assertTrue((home / "DONE").exists())
                    self.assertIn("ABORT:", (home / "r/abort.txt").read_text())

    def test_poll_failure_during_completion(self):
        self.copy("wikidata-8b/scripts/config.sh")
        self.write("bench/wikidata-8b/state/ip", "dummy")
        self.stub("scp", ":")
        self.stub("sleep", ":")
        self.stub("ssh", '''case "${!#}" in
  *driver.log*) if [[ -f aborted ]]; then echo "ABORT: failed"; else touch aborted; fi ;;
  *"test -f DONE"*) test -f aborted && [[ "${!#}" != *abort.txt* ]] ;;
esac''')
        result = self.invoke(self.copy("wikidata-8b/scripts/run.sh"), EXECUTE="1", SPARQ_SHA="rev")
        self.assertEqual(result.returncode, 3, result.stdout)

    def test_validation_exit(self):
        source = (BENCH / "wikidata-8b/scripts/remote-8b.sh").read_text()
        header = source[:source.index('step "re-arm')]
        queries = source[source.index('if [ "$RC" -eq 0 ]; then'):source.index('[ "$DRY" = 1 ] || kill')]
        package = source[source.index('step "package results"'):]
        driver = self.write("validate", header + queries.replace("/usr/bin/time -v ", "") + "\n" + package)
        cli = self.stub("cli", '[[ "$3" != *P31* ]] || exit "$QUERY_RC"')
        for rc in (0, 7):
            with self.subTest(rc=rc):
                home = self.root / str(rc)
                proc = self.invoke(driver, "rev", HOME=str(home), CLI=cli, RC="0",
                                   QUERY_RC=str(rc), DRY_RUN="0")
                self.assertEqual(proc.returncode, rc, proc.stdout)
                self.assertTrue((home / "results.tgz").is_file())
                self.assertEqual((home / "r/queries-8B.log").read_text().count("Q[8B]"), 3)
                self.assertTrue((home / "DONE").exists())
                self.assertEqual((home / "r/abort.txt").exists(), rc != 0)

    def test_remote_exit(self):
        source = (BENCH / "wikidata-8b/scripts/remote-8b.sh").read_text()
        self.stub("tar", 'exit "$TAR_RC"')
        header = source[:source.index('step "re-arm')]
        package = source[source.index('step "package results"'):]
        driver = self.write("package", header + package)
        for rc, tar_rc in (("4", "0"), ("0", "5"), ("0", "0")):
            with self.subTest(rc=rc, tar=tar_rc):
                home = self.root / (rc + tar_rc)
                proc = self.invoke(driver, "rev", HOME=str(home), RC=rc, TAR_RC=tar_rc, DRY_RUN="0")
                self.assertEqual(proc.returncode == 0, rc == tar_rc == "0", proc.stdout)
                self.assertTrue((home / "DONE").exists())
                self.assertEqual((home / "r/abort.txt").exists(), proc.returncode != 0)
        result = self.invoke(driver, "rev", RC="0", DRY_RUN="1")
        self.assertEqual(result.returncode, 0)
        self.assertFalse((self.root / "DONE").exists())

    def test_transfer(self):
        self.copy("wikidata-8b/scripts/config.sh")
        self.write("bench/wikidata-8b/state/ip", "dummy")
        self.stub("scp", "exit 4")
        self.stub("ssh", 'if [[ "${!#}" == *nohup* ]]; then exit 5; fi')
        self.stub("sleep", ":")
        for script in ("run.sh", "collect.sh"):
            with self.subTest(script=script):
                runner = self.copy("wikidata-8b/scripts/" + script)
                proc = self.invoke(runner, EXECUTE="1", SPARQ_SHA="rev")
                self.assertNotEqual(proc.returncode, 0, proc.stdout)

        self.stub("scp", "exit 0")
        with self.subTest(case="start"):
            proc = self.invoke(self.copy("wikidata-8b/scripts/run.sh"), EXECUTE="1", SPARQ_SHA="rev")
            self.assertNotEqual(proc.returncode, 0, proc.stdout)
        self.stub("tar", "exit 6")
        self.stub("scp", 'touch "${!#}/results.tgz"')
        proc = self.invoke(self.copy("wikidata-8b/scripts/collect.sh"), EXECUTE="1")
        self.assertNotEqual(proc.returncode, 0, proc.stdout)

    def test_sp2b(self):
        runner = self.copy("sp2b/run-ec2.sh")
        self.write("bench/sp2b/queries-heavy/q.rq", "SELECT * WHERE {}")
        self.write("bench/sp2b/expected-rows-ec2.tsv", "250000\tq\t1\n2\tq\t1\n")
        gen = self.stub("gen", "echo data")
        cli = self.stub("cli", 'printf "q\\t1\\t1\\n%s" "$EXTRA"')
        for scale, extra in (("2", "x\tERROR\tbad\n"), ("3", ""), ("2", "")):
            with self.subTest(scale=scale, extra=extra):
                result = self.invoke(runner, SP2B_FULL_SCALES=scale, SP2B_CLI=cli,
                                     SP2B_GEN=gen, EXTRA=extra)
                self.assertEqual(result.returncode == 0, scale == "2" and not extra, result.stderr)

    def test_fo_count(self):
        runner = self.copy("fo-km/validate_tasks.py")
        query = "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }"
        task = dict(id="one", kind="count", select={"gufo": query}, gold_count=1,
                    gold_keys=["a"], no_fo=query)
        self.write("bench/fo-km/tasks.jsonl", json.dumps(task))
        self.stub("cargo", '''echo n; echo ---
if [[ "$*" == *no-fo.ttl* ]]; then printf "%s" "$NO_FO"; else printf "%s" "$FO"; fi''')
        for fo, no_fo in (("1\n", "0\n"), ("1\n", ""), ("1\n", "0\n0\n"), ("bad\n", "0\n")):
            with self.subTest(fo=fo, no_fo=no_fo):
                result = subprocess.run([sys.executable, runner], cwd=self.root,
                                        env=dict(self.env, FO=fo, NO_FO=no_fo),
                                        capture_output=True, text=True, timeout=5)
                self.assertEqual(result.returncode == 0, fo == "1\n" and no_fo == "0\n", result.stdout)

    def test_deletion(self):
        runner = self.copy("reason-deletion/run.sh")
        self.copy("reason-deletion/parse_and_assert.py")
        self.stub("git", "echo rev")
        self.stub("bench/reason-deletion/gen.sh", "echo data")
        self.write("bench/reason-deletion/expected.tsv", "small\t1\t8\t9\t9\t9\n")
        cli = self.stub("driver", 'printf "%s" "$OUTPUT"; exit "$RC"')
        data = "parsed 8 triples in 1s\n"
        for label in ("RDFS (MaterializedGraph)", "OWL 2 RL (MaterializedOwlGraph, mono)",
                      "OWL 2 RL (MaterializedOwlGraph, fixpoint)"):
            data += f"== {label} ==\ninitial incremental build: 1s closure 9 (base 8)\n"
        for case, rows, rc in (("failed", data, "1"), ("duplicate", data + data, "0"),
                               ("section", data + data.split("\n", 1)[1], "0"),
                               ("closure", data + data.splitlines(True)[-1], "0"),
                               ("wrong", data.replace("closure 9", "closure 8", 1), "0"),
                               ("valid", data, "0")):
            with self.subTest(case=case):
                out = self.root / case
                result = self.invoke(runner, BIN=cli, OUTPUT=rows, RC=rc, REASONDEL_TIERS="small",
                                     REASONDEL_CACHE=str(self.root), REASONDEL_JSON_OUT=str(out))
                self.assertEqual(result.returncode == 0, case == "valid", result.stderr)
                if out.exists() or case == "valid":
                    verdict = json.loads(out.read_text())["correctness"]["differential"]
                    self.assertEqual(verdict, "pass" if case == "valid" else "fail")
                self.assertEqual(bool(result.stdout), case == "valid")

    def test_seam_results(self):
        script = (BENCH / "scripts/seam_a_e2e.sh").read_text()
        report = self.write("report", "set -euo pipefail\n" + script[script.index("# ---- 6."):])
        rows = "filter\t1\t2\ngroupby\t2\t1\n"
        self.write("off.tsv", rows)
        for data in (rows, rows + rows, rows.splitlines(True)[0], rows.replace("groupby\t2", "groupby\tERROR"),
                     rows.replace("filter\t1", "filter\t0")):
            with self.subTest(data=data):
                self.write("on.tsv", data)
                result = self.invoke(report, BENCH_TMP=str(self.root))
                self.assertEqual(result.returncode == 0, data == rows, result.stdout)
                self.assertEqual("metric_us" in result.stdout, data == rows)

    def test_cwm(self):
        body = (BENCH / "inference/get-cwm.sh").read_text()
        self.stub("cwm", "echo '<urn:/b> <urn:/q> <urn:/a>'; exit 4")
        check = self.write("check", "set -euo pipefail\n" + body[body.index("derived="):])
        proc = self.invoke(check, DIR=str(self.root))
        self.assertNotEqual(proc.returncode, 0, proc.stdout)


if __name__ == "__main__":
    unittest.main()
