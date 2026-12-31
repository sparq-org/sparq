#!/usr/bin/env python3
"""Tests for bench/fo-km/round2/links.py: the placements, the choice of settings and the verdict.

They need no build. The example kge_arms of crates/sparq-vectors has tests of its own.
"""

import contextlib
import importlib.util
import io
import itertools
import json
import re
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("links", ROOT / "bench/fo-km/round2/links.py")
links = importlib.util.module_from_spec(spec)
spec.loader.exec_module(links)

LIMITS = links.rules()
GRAPH = tomllib.loads((links.HERE / "links.toml").read_text(encoding="utf-8"))
SEEDS = range(1, LIMITS["seeds"] + 1)
TOKEN = re.compile(r'#[^\n]*|"(?:[^"\\]|\\.)*"(?:@[\w-]+|\^\^\S+)?|<[^>]*>|[\w-]*:[\w.-]*\w|\ba\b|[;,.]|\[|\]')


def quiet(function, *args):
    with contextlib.redirect_stdout(io.StringIO()) as out:
        result = function(*args)
    return result, out.getvalue()


def axioms(path):
    """The subclass and disjointness axioms of a Turtle file, with prefixed names."""
    text = re.sub(r"(?m)^@prefix.*$", "", path.read_text(encoding="utf-8"))
    found = {"rdfs:subClassOf": set(), "owl:disjointWith": set()}
    subject = verb = None
    for token in TOKEN.findall(text):
        if token.startswith("#"):
            continue
        if token == ".":
            subject = verb = None
        elif token == ";":
            verb = None
        elif subject is None:
            subject = token
        elif verb is None:
            verb = token
        elif token != "," and verb in found:
            found[verb].add((subject, token))
    return found["rdfs:subClassOf"], found["owl:disjointWith"]


def above(name, below):
    """A class and all classes over it."""
    found, new = set(), {name}
    while new:
        found |= new
        new = {high for low, high in below if low in new} - found
    return found


class Placements(unittest.TestCase):
    def setUp(self):
        self.own, _ = axioms(ROOT / "crates/sparq-kb/ontology/pkg/pkg.ttl")
        self.arms = {}
        for name, files in links.arms().items():
            read = [axioms(path) for path in files]
            self.arms[name] = tuple(set().union(*(r[i] for r in read)) for i in (0, 1))

    def rules_out(self, name):
        """The pairs of classes of the graph that an arm makes disjoint."""
        below, disjoint = self.arms[name]
        over = {c: above(c, below | self.own) for c in GRAPH["classes"]}
        return {
            (a, b)
            for a, b in itertools.product(over, repeat=2)
            if any((x in over[a] and y in over[b]) or (x in over[b] and y in over[a]) for x, y in disjoint)
        }

    def test_the_plan_agrees_with_the_files(self):
        plan = (links.HERE / "PLAN.md").read_text(encoding="utf-8")
        self.assertEqual(len(GRAPH["classes"]), 9)
        self.assertIn("names the nine classes", plan)
        self.assertIn(f"gives all {len(GRAPH['relations'])} a domain and a range", plan)
        self.assertEqual(len(self.arms), 10)
        self.assertIn(f"which takes {len(self.arms[links.CONTROL][1])} axioms", plan)
        without = sorted(name for name in self.arms if not self.rules_out(name))
        self.assertEqual(without, ["gist", "no-fo", "proton", "schema-org"])
        self.assertIn("PROTON, gist and schema.org have no disjoint classes among those used here", plan)

    def test_every_ontology_places_every_class(self):
        namespaces = {a["id"]: a.get("namespace") for a in links.load("arms.toml", "arm").values()}
        for name, files in links.arms().items():
            if name in (links.BASELINE, links.CONTROL):
                self.assertEqual(self.arms[name][0], set())
                continue
            text = files[1].read_text(encoding="utf-8")
            prefix = re.search(rf"@prefix (\w+):\s+<{re.escape(namespaces[name])}> \.", text)[1]
            for own in GRAPH["classes"]:
                over = above(own, self.arms[name][0] | self.own)
                self.assertTrue(any(c.startswith(prefix + ":") for c in over), (name, own))

    def test_no_arm_puts_a_thing_into_two_disjoint_classes(self):
        for name in self.arms:
            ruled_out = self.rules_out(name)
            for own in GRAPH["classes"]:
                self.assertNotIn((own, own), ruled_out, name)
            # Sources and documents overlap, and both are expressions.
            for pair in itertools.product(["pkg:Source", "pkg:Document", "fabio:Expression"], repeat=2):
                self.assertNotIn(pair, ruled_out, name)
        self.assertIn(("pkg:Task", "pkg:Crate"), self.rules_out("bfo"))
        self.assertNotIn(("pkg:CrateFeature", "pkg:Crate"), self.rules_out("bfo"))
        self.assertIn(("pkg:CrateFeature", "pkg:Crate"), self.rules_out("gufo"))
        # The control tells all classes apart that do not overlap.
        self.assertEqual(len(self.rules_out(links.CONTROL)), 9 * 9 - 6 - 3 * 3)

    def test_the_options_name_the_graph_in_full(self):
        options = links.graph_options()
        self.assertEqual(options.count("--relation"), len(GRAPH["relations"]))
        files = [b for a, b in zip(options, options[1:]) if a == "--graph"]
        self.assertEqual(files, [str(ROOT / name) for name in [*GRAPH["files"], "target/sparq-kb/tree.ttl"]])
        self.assertIn("https://sparq.dev/ns/pkg#dependsOn https://sparq.dev/ns/pkg#Task https://sparq.dev/ns/pkg#Task",
                      options)
        used = {name for relation in GRAPH["relations"] for name in relation}
        self.assertFalse(used & set(GRAPH["left_out"]))
        self.assertTrue({c for _, *ends in GRAPH["relations"] for c in ends} <= set(GRAPH["classes"]))


class Statistics(unittest.TestCase):
    def test_known_values(self):
        with mock.patch.object(links, "TEST_TO_TRAIN", 0):
            # The ordinary t-test: t = 4.2426 with 4 degrees of freedom.
            self.assertAlmostEqual(links.t_test([1, 2, 3, 4, 5]), 0.0132356, places=6)
            self.assertAlmostEqual(links.t_test([-1, -2, -3, -4, -5]), 0.0132356, places=6)
            # From the table of the t distribution: 2.0930 leaves 5 % with 19 degrees of freedom.
            values = [1.0, -1.0] * 10
            shift = 2.0930240544 * (20 / 19) ** 0.5 / 20**0.5
            self.assertAlmostEqual(links.t_test([v + shift for v in values]), 0.05, places=6)
        # The correction makes it more careful, and more seeds don't take it away.
        self.assertGreater(links.t_test([1, 2, 3, 4, 5]), 0.0132356)
        noisy = [0.1, -0.1, 0.12, -0.08] * 100
        self.assertGreater(links.t_test(noisy), 0.5)

    def test_differences_without_spread(self):
        self.assertEqual(links.t_test([0.0] * 5), 1.0)
        self.assertEqual(links.t_test([0.5] * 5), 0.0)
        self.assertAlmostEqual(links.t_test([1000 + i for i in range(5)]), 0.0, places=9)


def made_up(gains):
    """Results in which each arm has the baseline's MRR plus its gain, and some noise of its own."""
    found = {}
    for i, name in enumerate(links.arms()):
        found[name] = {}
        for seed in SEEDS:
            noise = 0.001 * ((seed * (i + 3)) % 7 - 3)
            mrr = 0.2 + 0.01 * (seed % 5) + gains.get(name, 0) + noise
            found[name][seed] = {"arm": name, "seed": seed, "queries": 600 + seed, "mrr": mrr,
                                 "all_candidates": 0.2, "ruled_out": 0.25}
    return found


class Verdict(unittest.TestCase):
    def test_nothing_helps(self):
        result = links.verdicts(made_up({"gufo": -0.05, "bfo": LIMITS["gain"] * 0.8}), LIMITS)
        # BFO's gain is no accident, but too small to count.
        self.assertLess(result["arms"]["bfo"]["no-fo"]["p"], LIMITS["alpha"])
        self.assertEqual((result["helps"], result["beats_control"], result["control_helps"]), ([], [], False))
        self.assertLess(result["arms"]["gufo"]["no-fo"]["gap"], -0.04)

    def test_an_ontology_has_to_beat_our_own_disjoint_classes(self):
        gains = {"gufo": 0.04, "sumo": 0.06, links.CONTROL: 0.04}
        result = links.verdicts(made_up(gains), LIMITS)
        self.assertEqual(result["helps"], ["gufo", "sumo"])
        self.assertEqual(result["beats_control"], ["sumo"])
        self.assertTrue(result["control_helps"])

    def test_holm_corrects_over_the_eight_ontologies(self):
        found = made_up({})
        # An effect that would pass alone.
        for seed in SEEDS:
            found["gist"][seed]["mrr"] = found["no-fo"][seed]["mrr"] + 0.02 + (0.055 if seed % 2 else -0.055)
        gaps = [found["gist"][s]["mrr"] - found["no-fo"][s]["mrr"] for s in SEEDS]
        with mock.patch.object(links, "TEST_TO_TRAIN", 0):
            alone = links.t_test(gaps)
            result = links.verdicts(found, {**LIMITS, "alpha": alone * 1.5})
        self.assertGreater(result["arms"]["gist"]["no-fo"]["p"], alone * 1.5)
        self.assertEqual(result["helps"], [])


class Runs(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.file = Path(folder.name) / "run.jsonl"
        self.calls = []

    def answer(self, command, **_):
        """Stands in for the example: a good result for each arm with one setting only."""
        options = [(command[i], command[i + 1]) for i in range(1, len(command) - 1) if command[i].startswith("--")]
        value = dict(options)
        names = [v.split("=")[0] for k, v in options if k == "--arm"]
        self.calls.append((value["--part"], names, "--uniform" in command, value["--l2"], value["--seeds"]))
        rows = [{"relations": [1], "triples": 1}]
        for seed, name in itertools.product(map(int, value["--seeds"].split(",")), names):
            best = ("--uniform" in command, value["--l2"]) == (name != "bfo", "0.001")
            rows.append({"arm": name, "seed": seed, "queries": 600, "mrr": (0.3 if best else 0.1) + seed % 3 / 100,
                         "all_candidates": 0.1, "ruled_out": 0.0})
        return mock.Mock(returncode=0, stdout="\n".join(map(json.dumps, rows)))

    def finished_run(self):
        with mock.patch.object(links, "build_tree"), mock.patch.object(links.subprocess, "run", self.answer):
            quiet(links.run, "tool", self.file)

    def test_each_arm_is_tested_once_with_its_best_setting(self):
        self.finished_run()
        head, found = links.read(self.file, LIMITS)
        self.assertEqual(head["settings"]["bfo"], {"uniform": False, "l2": 0.001})
        self.assertEqual({s["uniform"] for n, s in head["settings"].items() if n != "bfo"}, {True})
        tuned = [c for c in self.calls if c[0] == "valid"]
        self.assertEqual(len(tuned), 2 * len(LIMITS["l2"]))
        self.assertEqual({len(c[1]) for c in tuned}, {10})
        tested = [c for c in self.calls if c[0] == "test"]
        self.assertEqual(sorted(n for c in tested for n in c[1]), sorted(links.arms()))
        self.assertFalse({s for c in tuned for s in c[4].split(",")} & {s for c in tested for s in c[4].split(",")})
        self.assertTrue(all(row["mrr"] >= 0.3 for seeds in found.values() for row in seeds.values()))
        code, text = quiet(links.score, self.file)
        self.assertEqual(code, 0)
        self.assertIn("K3: no ontology helps to predict links.\nDeclaring our own classes disjoint does not help.", text)

    def test_a_run_that_does_not_fit_the_plan_gets_no_verdict(self):
        self.finished_run()
        lines = self.file.read_text().splitlines()

        def refused(changed):
            self.file.write_text("\n".join(changed) + "\n")
            with contextlib.redirect_stderr(io.StringIO()) as err:
                self.assertEqual(links.main(["score", str(self.file)]), 2)
            return err.getvalue()

        self.assertIn("not one result for each seed", refused(lines[:-1]))
        other = json.loads(lines[-1]) | {"queries": 599}
        self.assertIn("same queries", refused([*lines[:-1], json.dumps(other)]))
        with mock.patch.object(links, "rules", lambda: {**LIMITS, "gain": 0.001}):
            self.assertIn("has changed since this run", refused(lines))

    def test_the_published_run_fits_the_plan_and_says_what_the_readme_says(self):
        run = links.HERE / "links" / "run.jsonl"
        code, text = quiet(links.score, run)
        self.assertEqual(code, 0)
        self.assertIn("K3: no ontology helps to predict links.\nDeclaring our own classes disjoint does not help.", text)
        result = links.verdicts(links.read(run, LIMITS)[1], LIMITS)["arms"]
        readme = (links.HERE / "README.md").read_text(encoding="utf-8")
        self.assertIn("**No ontology helps.** With each of them the model does a little worse", readme)
        gaps = {name: row["no-fo"] for name, row in result.items() if name != "no-fo"}
        control = gaps.pop(links.CONTROL)
        self.assertTrue(all(-0.03 < row["gap"] < 0 for row in gaps.values()))
        self.assertEqual([name for name, row in gaps.items() if row["p"] < 0.05], ["schema-org"])
        self.assertTrue(0 < control["gap"] < LIMITS["gain"] and control["p"] > 0.05)
        self.assertEqual(sorted(name for name in gaps if result[name]["ruled_out"] > 0.45),
                         ["bfo", "dolce-dul", "gfo", "gufo", "sumo"])

    def test_the_checksum_ignores_comments_and_nothing_else(self):
        before = links.digest()
        real = Path.read_text
        for old, new, same in [("\n# ", "\n# not ", True), ("sumo:Attribute .", "sumo:Procedure .", False)]:
            with mock.patch.object(Path, "read_text", lambda p, **k: real(p, **k).replace(old, new)):
                self.assertEqual(links.digest() == before, same, old)

    def test_a_failing_runner_is_an_error(self):
        broken = mock.Mock(returncode=2, stderr="error: overlay 3 contradicts the graph")
        with mock.patch.object(links.subprocess, "run", return_value=broken), self.assertRaises(links.PlanError) as e:
            links.choose("tool", LIMITS)
        self.assertIn("overlay 3 contradicts", str(e.exception))
        short = mock.Mock(returncode=0, stdout='{"triples": 1}\n{"arm": "no-fo", "seed": 1001}\n')
        with mock.patch.object(links.subprocess, "run", return_value=short), self.assertRaises(links.PlanError) as e:
            links.choose("tool", LIMITS)
        self.assertIn("1 results for 10 arms", str(e.exception))


if __name__ == "__main__":
    unittest.main()
