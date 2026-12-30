#!/usr/bin/env python3
"""The loader of bench/benchmarks.d/ and bench/dashboard/competitors.d/, and its rules.

Run:  python3 scripts/tests/test_bench_registry.py
"""
from __future__ import annotations

import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from lib import bench_registry as registry  # noqa: E402

ONE = '[[benchmark]]\nid = "one"\nname = "One"\ncategory = "query"\nstatus = "ok"\ninvoke = "run \\"$X\\"\\nnext"\n'
SHARED = {"schema_version": 1, "gathered_at_utc": "", "gathered_by": "",
          "engines": [{"id": "a"}], "oxigraph_compare_note": ""}


class Folder(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)

    def write(self, **files: object) -> None:
        for name, content in files.items():
            text = content if isinstance(content, str) else json.dumps(content)
            (self.dir / name.replace("__", ".")).write_text(text, encoding="utf-8")


class RegistryRules(Folder):
    def errors(self) -> str:
        with self.assertRaises(registry.RegistryError) as caught:
            registry.load_registry(self.dir)
        return str(caught.exception)

    def test_loads_suites_families_and_exemptions_in_name_order(self):
        self.write(two__toml='[[benchmark]]\nid = "two-b"\n[[benchmark]]\nid = "two-a"\n',
                   one__toml=ONE, crate__toml='[crate_exemptions]\ncrate = "Thin binding"\n',
                   README__md="# not a suite")
        loaded = registry.load_registry(self.dir)
        self.assertEqual([s["id"] for s in loaded["benchmark"]], ["one", "two-b", "two-a"])
        self.assertEqual(loaded["benchmark"][0]["invoke"], 'run "$X"\nnext')
        self.assertEqual(loaded["crate_exemptions"], {"crate": "Thin binding"})

    def test_duplicate_id(self):
        # The same id fits two file names only as a member of a family.
        self.write(one__toml='[[benchmark]]\nid = "one-two"\n')
        (self.dir / "one-two.toml").write_text('[[benchmark]]\nid = "one-two"\n')
        self.assertIn("duplicate id 'one-two'", self.errors())

    def test_duplicate_id_in_one_file(self):
        self.write(one__toml=ONE + ONE)
        self.assertIn("duplicate id 'one'", self.errors())

    def test_unknown_field(self):
        self.write(one__toml=ONE + 'invokes = "x"\n')
        self.assertIn("one.toml: one: unknown field 'invokes'", self.errors())

    def test_unknown_table(self):
        self.write(one__toml=ONE + '[crate_exemption]\none = "x"\n')
        self.assertIn("one.toml: unknown table 'crate_exemption'", self.errors())

    def test_file_name_does_not_match(self):
        self.write(on__toml=ONE)
        self.assertIn("on.toml: one: the id must be 'on' or start with 'on-'", self.errors())

    def test_exemption_in_the_file_of_another_crate(self):
        self.write(one__toml='[crate_exemptions]\ntwo = "Thin binding"\n')
        self.assertIn("the exemption of 'two' belongs in two.toml", self.errors())

    def test_coverage_table_has_every_crate_with_its_suites_or_reason(self):
        self.write(one__toml=ONE.replace("status", 'crates = ["a", "b"]\nstatus')
                   + ONE.replace('"one"', '"one-old"').replace('"ok"', '"stale"\ncrates = ["c", "a"]'),
                   d__toml='[crate_exemptions]\nd = "Thin binding"\n')
        table = registry.coverage_table(registry.load_registry(self.dir), {"d", "c", "b", "a"})
        self.assertEqual(table.splitlines()[2:], [
            "| `a` | `one` |", "| `b` | `one` |", "| `c` | **nothing, and no reason** |",
            "| `d` | Thin binding |"])

    def test_broken_file(self):
        self.write(one__toml=ONE, two__toml='[[benchmark]]\nid = "two\n')
        self.assertIn("two.toml: not valid TOML", self.errors())

    def test_files_that_would_be_skipped_in_silence(self):
        self.write(one__tml=ONE)
        self.assertIn("one.tml", self.errors())
        (self.dir / "one.tml").unlink()
        for text, message in (("", "holds no"), ('[benchmark]\nid = "one"\n', "use [[benchmark]]"),
                              ('benchmark = ["one"]\n', "use [[benchmark]]"),
                              ('[[benchmark]]\nname = "One"\n', "has no id")):
            self.write(one__toml=text)
            self.assertIn(message, self.errors())

    def test_every_broken_rule_is_reported_at_once(self):
        self.write(one__toml=ONE + "typo = 1\n", two__toml="= 1")
        self.assertEqual(len(self.errors().splitlines()), 2)


class SuitesAtACommit(Folder):
    def git(self, *args: str) -> None:
        env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
        subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
                       cwd=self.dir, env=env, check=True, capture_output=True)

    def test_reads_the_files_and_the_single_file_before_them(self):
        (self.dir / "bench/benchmarks.d").mkdir(parents=True)
        self.git("init", "-q")
        self.git("commit", "-q", "--allow-empty", "-m", "none")
        old = self.dir / "bench/benchmarks.toml"
        old.write_text(ONE)
        self.git("add", ".")
        self.git("commit", "-q", "-m", "single file")
        old.unlink()
        (self.dir / "bench/benchmarks.d/two.toml").write_text('[[benchmark]]\nid = "two"\n')
        (self.dir / "bench/benchmarks.d/README.md").write_text("x")
        self.git("add", ".")
        self.git("commit", "-q", "-m", "one file per suite")
        for ref, ids in (("HEAD", {"two"}), ("HEAD~1", {"one"}), ("HEAD~2", set())):
            self.assertEqual(registry.suite_ids_at(ref, self.dir), ids)


class CompetitorRules(Folder):
    def setUp(self):
        super().setUp()
        self.write(shared__json=SHARED)

    def errors(self) -> str:
        with self.assertRaises(registry.RegistryError) as caught:
            registry.load_competitors(self.dir)
        return str(caught.exception)

    def test_joins_the_files(self):
        self.write(b__json={"suite": "b", "engines": [{"id": "c"}], "values": {"m": {"a": 1}},
                            "references": [{"suite": "B"}]})
        for suite in ("a", "watdiv", "sp2b-http", "sp2b"):
            (self.dir / f"{suite}.same-box.json").write_text(json.dumps({"suite": suite}))
        loaded = registry.load_competitors(self.dir)
        self.assertEqual([e["id"] for e in loaded["engines"]], ["a", "c"])
        self.assertEqual(loaded["values"], {"m": {"a": 1}})
        self.assertEqual(loaded["references"], [{"suite": "B"}])
        self.assertEqual([c["suite"] for c in loaded["same_box_comparisons"]],
                         ["sp2b", "sp2b-http", "watdiv", "a"])

    def test_rules(self):
        for content, message in (
            ({"suite": "c"}, "b.json: its \"suite\" must be 'b'"),
            ({"suite": "b", "valuess": {}}, "b.json: unknown field 'valuess'"),
            ({"suite": "b", "engines": [{"id": "a"}]}, "duplicate engine id 'a'"),
            ('{"suite": "b"', "b.json: not valid JSON"),
            ('{"suite": "b", "suite": "b"}', "b.json: not valid JSON: a key is there twice"),
            ([], "b.json: not a JSON object"),
        ):
            with self.subTest(message=message):
                self.write(b__json=content)
                self.assertIn(message, self.errors())

    def test_a_metric_in_two_files(self):
        for suite in ("b", "c"):
            self.write(**{f"{suite}__json": {"suite": suite, "values": {"m": {"a": 1}}}})
        self.assertIn("c.json: duplicate values for 'm'", self.errors())

    def test_same_box_file_name_and_shared_fields(self):
        (self.dir / "b.same-box.json").write_text('{"suite": "c"}')
        self.assertIn("b.same-box.json: its \"suite\" must be 'b'", self.errors())
        (self.dir / "b.same-box.json").unlink()
        self.write(shared__json={**SHARED, "note": ""})
        self.assertIn("unknown field 'note'", self.errors())
        (self.dir / "shared.json").unlink()
        self.assertIn("shared.json is missing", self.errors())


class TheRepository(unittest.TestCase):
    def run_main(self, *args: str) -> tuple[int, str]:
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            code = registry.main(list(args))
        return code, out.getvalue()

    def test_no_assembled_copy_is_tracked(self):
        listed = subprocess.run(
            ["git", "ls-files", registry.OLD_REGISTRY, "bench/dashboard/competitors.json"],
            cwd=ROOT, check=True, capture_output=True, text=True).stdout.split()
        self.assertEqual([path for path in listed if (ROOT / path).exists()], [])

    def test_commands(self):
        suites = registry.load_registry()["benchmark"]
        code, out = self.run_main("list")
        self.assertEqual((code, len(out.splitlines())), (0, len(suites)))
        code, out = self.run_main("invoke", "sp2b")
        self.assertEqual(code, 0)
        self.assertIn('bench "$CORPUS" turtle', out)
        self.assertEqual(self.run_main("invoke", "no-such-suite"), (1, ""))
        code, out = self.run_main("competitors")
        self.assertEqual((code, json.loads(out)), (0, registry.load_competitors()))


if __name__ == "__main__":
    unittest.main()
