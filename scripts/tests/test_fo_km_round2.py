#!/usr/bin/env python3
"""Tests for bench/fo-km/round2: the plan's files, and the scoring with made-up answers.

They need no build. crates/sparq-kb/tests/fo_km_round2.rs runs the queries on the real graph.
"""

import contextlib
import importlib.util
import io
import itertools
import json
import random
import re
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("round2", ROOT / "bench/fo-km/round2/round2.py")
round2 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(round2)

ARMS = round2.load("arms.toml", "arm")
TASKS = round2.load("tasks.toml", "task")
LIMITS = round2.rules()
# Enough for these tests, and much faster than the plan's number.
QUICK = {**LIMITS, "resamples": 400}


def quiet(function, *args, **kwargs):
    with contextlib.redirect_stdout(io.StringIO()) as out:
        result = function(*args, **kwargs)
    return result, out.getvalue()


class PlanFiles(unittest.TestCase):
    def test_the_text_of_the_plan_agrees_with_the_files(self):
        plan = (ROOT / "bench/fo-km/round2/PLAN.md").read_text(encoding="utf-8")
        kinds = [sum(t["kind"] == k for t in TASKS.values()) for k in ("TH", "ER", "CC")]
        self.assertIn(
            f"{len(TASKS)}, in [`tasks.toml`](tasks.toml): {kinds[0]} need only the class tree, "
            f"{kinds[1]} need a property as well, and {kinds[2]} relate",
            plan,
        )
        self.assertIn(f"{len(ARMS) * len(TASKS)} in all", plan)
        self.assertGreaterEqual(len(TASKS), LIMITS["min_tasks"])
        for arm in ARMS.values():
            if arm["id"] != "no-fo":
                self.assertIn(arm["name"], plan)

    def test_every_overlay_places_the_four_classes_and_has_its_arms_terms(self):
        for arm in ARMS.values():
            text = (round2.OVERLAYS / arm["overlay"]).read_text(encoding="utf-8")
            if not arm.get("terms"):
                self.assertNotIn("subClassOf", text.split("@prefix", 1)[1])
                continue
            with self.subTest(arm["id"]):
                prefix = re.search(rf"@prefix (\w+):\s+<{re.escape(arm['namespace'])}> \.", text)[1]
                for name in ("Task", "Finding", "Source", "Technique"):
                    self.assertRegex(text, rf"(?m)^pkg:{name}\s+rdfs:subClassOf {prefix}:\w+ \.$")
                for group, term in arm["terms"].items():
                    self.assertIn(group, round2.GROUPS)
                    for name in term["any"] + term.get("but", []):
                        self.assertRegex(text, rf"(?m)^{prefix}:{name}\s+a owl:Class ;")

    def test_no_question_gives_a_class_name_away(self):
        names = round2.class_names()
        for wanted in ("finding", "claim", "digital document", "generically dependent continuant", "how to"):
            self.assertIn(wanted, names)
        self.assertEqual(round2.leaking_words("Name all claims and each digital document.", names),
                         ["claim", "digital document", "document"])
        self.assertEqual(round2.leaking_words("Is a taskmaster proclaiming?", names), [])
        for task in TASKS.values():
            self.assertEqual(round2.leaking_words(task["question"], names), [], task["id"])

    def test_an_id_may_not_be_used_twice(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(round2, "HERE", Path(folder)):
            (Path(folder) / "x.toml").write_text('[[task]]\nid = "a"\n[[task]]\nid = "a"\n')
            with self.assertRaises(round2.PlanError):
                round2.load("x.toml", "task")


class Queries(unittest.TestCase):
    def test_the_groups_become_the_classes_of_the_graph_or_of_the_arm(self):
        query = "SELECT ?x WHERE { {claim ?x} {work ?y} }"
        self.assertTrue(round2.render(query, None).endswith(
            "SELECT ?x WHERE { { { ?x a pkg:Finding } } { { ?y a pkg:Task } } }"))
        dul = round2.render(query, ARMS["dolce-dul"])
        self.assertIn(f"PREFIX fo: <{ARMS['dolce-dul']['namespace']}>\n", dul)
        self.assertTrue(dul.endswith(
            "SELECT ?x WHERE { { { { ?x a fo:Description } } FILTER NOT EXISTS { { ?x a fo:Method } } } "
            "{ { ?y a fo:Action } } }"), dul)
        self.assertIn("{ { ?z a fo:Object } UNION { ?z a fo:AbstractIndividual } }",
                      round2.render("{content ?z}", ARMS["gufo"]))

    def test_an_arm_without_a_term_has_no_query(self):
        self.assertIsNone(round2.render("{method ?x}", ARMS["bfo"]))
        self.assertIsNone(round2.render("{work ?x}", ARMS["no-fo"]))
        with self.assertRaises(round2.PlanError):
            round2.render("{unheard ?x}", None)

    def fake_ask(self, wrong=None, shipped=("schema-org.ttl",)):
        """Answers as if the overlays were right, but for the queries with the text `wrong`."""

        def ask(_, query, overlay):
            if "PREFIX fo:" in query and overlay == "no-fo.ttl":
                return [["7" if any(ARMS[o[:-4]]["namespace"] in query and "Action" in query for o in shipped) else "0"]]
            bare = query[query.index("SELECT"):]
            task = next(t for t in TASKS.values() for a in (None, *ARMS.values())
                        if (r := round2.render(t["query"], a)) and r.endswith(bare))
            if wrong and wrong in query:
                return [["1", "99"]]
            if task["answer"] == "groups":
                return [[k, "3"] for k in task.get("keys", ["a"])]
            return [["5"]]

        return ask

    def test_check_finds_a_wrong_mapping_and_a_class_that_the_graph_has_anyway(self):
        with mock.patch.object(round2, "ask", self.fake_ask()):
            code, text = quiet(round2.check, "tool")
        self.assertEqual((code, "error" in text), (0, False), text)
        with mock.patch.object(round2, "ask", self.fake_ask(wrong="fo:Topic")):
            code, text = quiet(round2.check, "tool")
        self.assertEqual(code, 1)
        self.assertIn("error: th04 with proton: got", text)
        self.assertNotIn("with sumo", text)
        with mock.patch.object(round2, "ask", self.fake_ask(shipped=("schema-org.ttl", "gfo.ttl"))):
            code, text = quiet(round2.check, "tool")
        self.assertIn("error: gfo: work has 7 entries without the overlay", text)
        with mock.patch.object(round2, "ask", self.fake_ask(shipped=())):
            code, text = quiet(round2.check, "tool")
        self.assertIn("error: schema-org: work has 0 entries without the overlay", text)

    def test_an_empty_right_answer_stops_a_run_and_not_the_check(self):
        def ask(*args):
            rows = self.fake_ask()(*args)
            return [["0"]] if rows == [["5"]] else rows

        with mock.patch.object(round2, "ask", ask):
            code, text = quiet(round2.check, "tool")
            self.assertEqual(code, 0)
            self.assertIn("note: th01: the right answer is empty", text)
            with tempfile.TemporaryDirectory() as folder, self.assertRaises(round2.PlanError):
                quiet(round2.prepare, "tool", Path(folder) / "run")

    def test_a_question_has_to_name_the_keys(self):
        tasks = {"x": {**TASKS["cc12"], "keys": ["closed", "open"]}}

        def ask(_, query, overlay):
            alone = "PREFIX fo:" in query and overlay == "no-fo.ttl"
            return [["0"]] if alone else [["closed", "3"], ["not-closed", "4"]]

        with mock.patch.object(round2, "load", lambda name, _: tasks if name == "tasks.toml" else ARMS), \
                mock.patch.object(round2, "ask", ask):
            code, text = quiet(round2.check, "tool")
        self.assertIn("cc12: the keys are ['closed', 'not-closed'], the question says ['closed', 'open']", text)
        self.assertIn(f"1 questions, the plan asks for {LIMITS['min_tasks']}", text)

    def test_prepare_writes_one_brief_for_each_pair_and_never_twice(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(round2, "ask", self.fake_ask()):
            run = Path(folder) / "run"
            self.assertEqual(quiet(round2.prepare, "tool", run)[0], 0)
            sessions = [json.loads(line) for line in (run / "sessions.jsonl").read_text().splitlines()]
            pairs = [(s["arm"], s["task"]) for s in sessions]
            self.assertEqual(sorted(pairs), sorted(itertools.product(ARMS, TASKS)))
            self.assertNotEqual(pairs, list(itertools.product(ARMS, TASKS)))
            brief = next(s["brief"] for s in sessions if (s["arm"], s["task"]) == ("gist", "th08"))
            self.assertTrue(brief.startswith("[FOKM2 task=th08 arm=gist]"))
            self.assertIn("--extra-graph bench/fo-km/overlays/gist.ttl --close owl-rl", brief)
            self.assertIn(TASKS["th08"]["question"], brief)
            self.assertIn("a number for each key (over-time, knowledge)", brief)
            self.assertNotIn("fo:", brief)
            gold = json.loads((run / "gold.json").read_text())
            self.assertEqual(gold["plan"], round2.digest())
            self.assertEqual(gold["answers"]["th08"], {"knowledge": 3, "over-time": 3})
            with self.assertRaises(round2.PlanError):
                quiet(round2.prepare, "tool", run)


class Answers(unittest.TestCase):
    def test_the_last_answer_line_counts(self):
        read = round2.final_answer
        self.assertEqual(read("I think so.\nANSWER: 3\nNo.\nANSWER: 12\n"), 12)
        self.assertEqual(read('**ANSWER: ["a", "b"]**'), ["a", "b"])
        self.assertEqual(read('`ANSWER: {"a": 1}`'), {"a": 1})
        for nothing in ("It is 12.", "ANSWER: null", "ANSWER: about 12"):
            self.assertIsNone(read(nothing))

    def test_an_answer_has_to_match_exactly(self):
        right = round2.is_right
        self.assertTrue(right(12, 12))
        self.assertTrue(right(12.0, 12))
        self.assertTrue(right(["b", "a", "a"], ["a", "b"]))
        self.assertTrue(right({"b": 2, "a": 1}, {"a": 1, "b": 2}))
        for given, gold in [(13, 12), ("12", 12), (True, 1), (None, 12), (["a"], ["a", "b"]), (["a", 1], ["a"]),
                            (["a", "b", "c"], ["a", "b"]), ({"a": 1}, {"a": 1, "b": 2}), ({"a": True}, {"a": 1}),
                            (12, ["a"]), (12, {"a": 1}), ([12], 12)]:
            self.assertFalse(right(given, gold), (given, gold))

    def test_collect_reads_the_tag_the_answer_and_the_tokens(self):
        def line(text, fresh, cached):
            usage = {"input_tokens": fresh, "cache_read_input_tokens": cached}
            return json.dumps({"type": "assistant", "message": {"usage": usage, "content": [{"type": "text", "text": text}]}})

        with tempfile.TemporaryDirectory() as folder:
            logs, run = Path(folder) / "logs", Path(folder)
            logs.mkdir()
            start = json.dumps({"type": "user", "message": "[FOKM2 task=th01 arm=dolce-dul]\nEnd with ANSWER: 12"})
            (logs / "a.jsonl").write_text("\n".join([start, line("hm", 100, 0), line("ANSWER: 5", 10, 1000)]))
            (logs / "other.jsonl").write_text(line("ANSWER: 6", 1, 1))
            quiet(round2.collect, run, logs)
            rows = [json.loads(x) for x in (run / "answers.jsonl").read_text().splitlines()]
        self.assertEqual(rows, [{"task": "th01", "arm": "dolce-dul", "answer": 5, "tokens": 210.0}])


class Statistics(unittest.TestCase):
    def test_signed_rank_agrees_with_trying_all_signs(self):
        rng = random.Random(1)
        for _ in range(60):
            values = [rng.choice([-3, -2, -1, 0, 1, 2, 3]) for _ in range(rng.randint(1, 9))]
            kept = [v for v in values if v]
            order = sorted(abs(v) for v in kept)
            ranks = [mean_rank(order, abs(v)) for v in kept]
            seen = sum(r for r, v in zip(ranks, kept) if v > 0)
            sums = [sum(r for r, s in zip(ranks, signs) if s) for signs in itertools.product([0, 1], repeat=len(kept))]
            low, high = sum(s <= seen for s in sums), sum(s >= seen for s in sums)
            self.assertAlmostEqual(round2.signed_rank(values), min(1, 2 * min(low, high) / len(sums)))

    def test_signed_rank_is_the_sign_test_for_right_and_wrong(self):
        self.assertAlmostEqual(round2.signed_rank([1] * 8 + [0] * 20), 2 / 2**8)
        self.assertAlmostEqual(round2.signed_rank([1] * 9 + [-1]), 2 * 11 / 2**10)
        self.assertEqual(round2.signed_rank([0, 0]), 1.0)

    def test_holm(self):
        fixed = round2.holm({"a": 0.01, "b": 0.04, "c": 0.03, "d": 0.005})
        self.assertEqual({k: round(v, 6) for k, v in fixed.items()}, {"d": 0.02, "a": 0.03, "c": 0.06, "b": 0.06})
        self.assertEqual(round2.holm({"a": 0.7, "b": 0.9}), {"a": 1.0, "b": 1.0})

    def test_interval_and_median(self):
        low, high = round2.interval([0] * 20 + [1] * 20, round2.mean, 7, 2000)
        self.assertAlmostEqual(low, 0.35, delta=0.03)
        self.assertAlmostEqual(high, 0.65, delta=0.03)
        self.assertEqual((round2.median([3, 1, 2]), round2.median([4, 1, 2, 3])), (2, 2.5))


def mean_rank(order, value):
    places = [i + 1 for i, v in enumerate(order) if v == value]
    return sum(places) / len(places)


class Verdicts(unittest.TestCase):
    gold = {t: 1 for t in TASKS}

    def rows(self, right, tokens=None):
        """`right[arm]` questions are right, counted from the front. The other arms get half."""
        half = len(TASKS) // 2
        return {
            (a, t): {"arm": a, "task": t, "answer": 1 if i < right.get(a, half) else 0,
                     **({"tokens": tokens.get(a, 1000) + i} if tokens else {})}
            for a in ARMS for i, t in enumerate(TASKS)
        }

    def verdicts(self, right, tokens=None):
        return round2.verdicts(self.gold, self.rows(right, tokens), ARMS, TASKS, QUICK)

    def test_a_clear_win_and_a_small_one(self):
        found = self.verdicts({"gist": 32, "sumo": 19, "bfo": 5})
        self.assertTrue(found["arms"]["gist"]["no-fo"]["better"])
        self.assertTrue(found["arms"]["gist"]["gufo"]["better"])
        self.assertAlmostEqual(found["arms"]["gist"]["no-fo"]["gap"], 15 / 34)
        for arm in ("sumo", "bfo", "proton"):
            self.assertFalse(found["arms"][arm]["no-fo"]["better"], arm)
        self.assertNotIn("no-fo", found["arms"]["no-fo"])
        self.assertTrue(found["facade"])
        self.assertTrue(found["gist"]["kept"])

    def test_every_condition_is_needed(self):
        # Eight more right answers pass alone, but not after the correction for eight arms.
        found = self.verdicts({"gist": 24})["arms"]["gist"]["no-fo"]
        self.assertAlmostEqual(found["p"], min(1, 8 * 2 / 2**7))
        self.assertFalse(found["better"])
        rows = self.rows({"gist": 29})
        for change, better in [({}, True), ({"margin": 0.4}, False), ({"alpha": 0.001}, False)]:
            found = round2.verdicts(self.gold, rows, ARMS, TASKS, {**QUICK, **change})
            self.assertEqual(found["arms"]["gist"]["no-fo"]["better"], better, change)
        with mock.patch.object(round2, "interval", lambda *_: (0.0, 0.5)):
            found = round2.verdicts(self.gold, rows, ARMS, TASKS, QUICK)
        self.assertFalse(found["arms"]["gist"]["no-fo"]["better"])

    def test_only_everyday_words_decide_k1(self):
        self.assertFalse(self.verdicts({"sumo": 34})["facade"])
        self.assertTrue(self.verdicts({"schema-org": 34})["facade"])

    def test_gist_falls_behind(self):
        self.assertTrue(self.verdicts({"schema-org": 18})["gist"]["kept"])
        self.assertFalse(self.verdicts({"schema-org": 30})["gist"]["kept"])

    def test_tokens(self):
        found = self.verdicts({}, tokens={"gist": 500, "sumo": 900, "bfo": 2000})["arms"]
        self.assertTrue(found["gist"]["tokens"]["cheaper"])
        self.assertFalse(found["sumo"]["tokens"]["cheaper"])
        self.assertFalse(found["bfo"]["tokens"]["cheaper"])
        self.assertNotIn("tokens", self.verdicts({})["arms"]["gist"])

    def test_the_kinds_and_the_missing_answers_are_counted(self):
        rows = self.rows({"gist": 10})
        rows["gist", "cc12"]["answer"] = None
        found = round2.verdicts(self.gold, rows, ARMS, TASKS, QUICK)["arms"]["gist"]
        self.assertEqual(found["kinds"], {"TH": 1.0, "ER": 0.0, "CC": 0.0})
        self.assertEqual(found["none"], 1)

    def score(self, change=None, plan=None, rows=None):
        rows = rows or self.rows({"gist": 34})
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(round2, "rules", lambda: QUICK):
            run = Path(folder)
            (run / "gold.json").write_text(json.dumps({"plan": plan or round2.digest(), "answers": self.gold}))
            lines = [json.dumps(r) for r in rows.values()]
            (run / "answers.jsonl").write_text("\n".join(change(lines) if change else lines))
            return quiet(round2.score, run)

    def test_the_report(self):
        code, text = self.score()
        self.assertEqual(code, 0)
        self.assertRegex(text, r"(?m)^\| gist \| 1\.00 \| 1\.00 \| 1\.00 \| 1\.00 \| 0 \| \+0\.50 \| .* \| yes \|$")
        self.assertRegex(text, r"(?m)^\| none \| 0\.50 \|.*\|  \|  \|  \|  \|$")
        self.assertIn("Better than gUFO: gist.\n", text)
        self.assertIn("No verdict on tokens", text)
        self.assertIn("K1: an ontology in everyday words helps.", text)
        self.assertIn("K2: gist keeps up with schema.org", text)
        self.assertIn("Needs fewer tokens than no ontology: gist.",
                      self.score(rows=self.rows({}, tokens={"gist": 100}))[1])

    def test_a_run_that_does_not_fit_is_not_scored(self):
        strange = json.dumps({"arm": "cyc", "task": "th01", "answer": 1})
        for change, plan, message in [
            (None, "0" * 64, "changed after this run"),
            (lambda x: x[1:], None, "1 sessions have no answer"),
            (lambda x: x + x[:1], None, "two answers"),
            (lambda x: x + [strange], None, "unknown session"),
        ]:
            with self.assertRaisesRegex(round2.PlanError, message):
                self.score(change, plan)
        few = dict(itertools.islice(TASKS.items(), 29))
        with mock.patch.object(round2, "load", lambda name, _: few if name == "tasks.toml" else ARMS):
            with self.assertRaisesRegex(round2.PlanError, "too few questions"):
                self.score()

    def test_the_published_results_are_what_the_runs_give(self):
        folder = ROOT / "bench/fo-km/round2"
        runs = sorted(path.parent for path in folder.glob("*/gold.json"))
        self.assertTrue(runs)
        published = (folder / "RESULTS.md").read_text(encoding="utf-8")
        for run in runs:
            table, verdict = quiet(round2.score, run)[1].strip().split("\n\n")
            self.assertIn(f"\n{table}\n", published, run.name)
            self.assertIn(f"\n{verdict}\n", published, run.name)

    def test_the_checksum_covers_the_plan_the_overlays_and_the_questions(self):
        before = round2.digest()
        read = Path.read_bytes
        for name in ("PLAN.md", "arms.toml", "tasks.toml", "gist.ttl"):
            with mock.patch.object(Path, "read_bytes", lambda p, n=name: read(p) + (b" " if p.name == n else b"")):
                self.assertNotEqual(round2.digest(), before, name)


if __name__ == "__main__":
    unittest.main()
