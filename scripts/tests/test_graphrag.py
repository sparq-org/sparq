#!/usr/bin/env python3
"""Tests for bench/graphrag: the made-up company, the vector file and the statistics.

They need no build and no model. crates/sparq-rag/tests/context.rs tests the retrieval.
"""

import contextlib
import importlib.util
import io
import json
import struct
import sys
import tempfile
import unittest
from collections import Counter, defaultdict
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
SUITE = ROOT / "bench/graphrag"


def load(name):
    spec = importlib.util.spec_from_file_location(f"graphrag_{name}", SUITE / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


generate, embed, summarize = load("generate"), load("embed"), load("summarize")


def run(module, *args):
    out = io.StringIO()
    with mock.patch.object(sys, "argv", [module.__name__, *map(str, args)]), contextlib.redirect_stdout(out):
        module.main()
    return out.getvalue()


def company(seed):
    with tempfile.TemporaryDirectory() as out:
        run(generate, out, "--seed", seed)
        return tuple((Path(out) / name).read_text(encoding="utf-8") for name in ("company.nq", "questions.jsonl"))


class Company(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.files = company(2788)
        cls.quads = [line.split(" ", 2) for line in cls.files[0].splitlines()]
        cls.questions = [json.loads(line) for line in cls.files[1].splitlines()]

    def test_the_seed_fixes_everything(self):
        self.assertEqual(self.files, company(2788))
        self.assertNotEqual(self.files, company(2789))

    def test_the_ontology_knows_every_term(self):
        ontology = (SUITE / "ontology.ttl").read_text(encoding="utf-8")
        used = {p for _, p, _ in self.quads if p.startswith(f"<{generate.TERMS}")}
        used |= {rest.split(" ")[0] for _, p, rest in self.quads if p == f"<{generate.RDF_TYPE}>"}
        for term in used:
            name = term.removeprefix(f"<{generate.TERMS}").removesuffix(">")
            self.assertRegex(ontology, rf"(?m):{name}\b", f"{name} is not in the ontology")

    def test_the_halves_share_no_template_and_each_has_all_kinds(self):
        parts, kinds = defaultdict(set), defaultdict(set)
        for q in self.questions:
            parts[q["part"]].add(q["id"].rsplit("-", 1)[0])
            kinds[q["part"]].add(q["kind"])
        self.assertEqual(set(parts), {"dev", "test"})
        self.assertFalse(parts["dev"] & parts["test"])
        self.assertEqual(kinds["dev"], kinds["test"])

    def test_a_question_names_one_thing_only(self):
        labels = Counter()
        name = {}
        for s, p, rest in self.quads:
            if p == f"<{generate.RDFS}label>":
                name[s] = json.loads(rest.rsplit(" ", 2)[0])
                labels[name[s]] += 1
        for q in self.questions:
            thing = next(word for word in q["query"].split() if word.startswith(f"<{generate.THING}"))
            self.assertEqual(labels[name[thing]], 1, q["question"])
            self.assertIn(name[thing].removeprefix("The "), q["question"])

    def test_no_document_states_a_conclusion_that_a_question_asks_for(self):
        stated = {p for _, p, _ in self.quads}
        for term in ("dependsOn", "basedIn", "worksUnder"):
            self.assertNotIn(f"<{generate.TERMS}{term}>", stated)


class Vectors(unittest.TestCase):
    def test_the_file_has_the_format_that_evaluate_reads(self):
        with tempfile.TemporaryDirectory() as out:
            path = Path(out) / "vectors.bin"
            embed.write(path, ["é", "ab"], [[1.0, -0.5], [0.0, 2.0]])
            expected = struct.pack("<II", 2, 2)
            expected += struct.pack("<I", 2) + "é".encode() + struct.pack("<2f", 1.0, -0.5)
            expected += struct.pack("<I", 2) + b"ab" + struct.pack("<2f", 0.0, 2.0)
            self.assertEqual(path.read_bytes(), expected)

    def test_a_missing_vector_is_an_error(self):
        with tempfile.TemporaryDirectory() as out, self.assertRaises(ValueError):
            embed.write(Path(out) / "vectors.bin", ["a", "b"], [[1.0]])


def row(setting, question, correct, **more):
    got = 2 if correct else 1
    values = {"setting": setting, "budget": 1000, "id": question, "part": "test", "kind": "list",
              "gold": 2, "read": got, "read_wrong": 0, "reasoned": got, "reasoned_wrong": 0,
              "tokens": 10, "facts": 4, "inferred": 1, "cited": 4, "microseconds": 1500}
    return {**values, **more}


class Statistics(unittest.TestCase):
    def test_an_extra_answer_is_not_right(self):
        self.assertTrue(summarize.right(row("all", "a-1", True)))
        self.assertFalse(summarize.right(row("all", "a-1", True, read_wrong=1)))
        self.assertFalse(summarize.right(row("all", "a-1", False)))

    def test_sign_test(self):
        self.assertEqual(summarize.sign_test(0, 0), 1)
        self.assertEqual(summarize.sign_test(3, 3), 1)
        self.assertAlmostEqual(summarize.sign_test(0, 5), 2 / 32)
        self.assertAlmostEqual(summarize.sign_test(1, 5), 2 * 7 / 64)

    def test_sign_flip(self):
        self.assertEqual(summarize.sign_flip([0, 0]), 1)
        self.assertAlmostEqual(summarize.sign_flip([-0.1, -0.5, -0.2, 0]), 2 / 8)
        self.assertAlmostEqual(summarize.sign_flip([0.1, 0.1, 0.1, -0.1]), 10 / 16)

    def test_holm(self):
        for got, want in zip(summarize.holm([0.04, 0.01, 0.03]), [0.06, 0.03, 0.06], strict=True):
            self.assertAlmostEqual(got, want)
        self.assertEqual(summarize.holm([0.9, 0.8]), [1, 1])

    def test_compare_counts_changes_and_groups_templates(self):
        rows = [row("all", f"{t}-{i}", i > 0) for t in "abc" for i in range(4)]
        rows += [row("less", f"{t}-{i}", i == 0 and t == "a") for t in "abc" for i in range(4)]
        rows += [row("less", "a-0", False, budget=500)]
        [(setting, gained, lost, like_these, other_kinds)] = summarize.compare(rows, 1000)
        self.assertEqual((setting, gained, lost), ("less", 1, 9))
        self.assertAlmostEqual(like_these, 2 * 11 / 1024)
        self.assertAlmostEqual(other_kinds, 2 / 8)

    def test_different_questions_cannot_be_compared(self):
        with self.assertRaises(ValueError):
            summarize.compare([row("all", "a-1", True), row("less", "a-2", True)], 1000)

    def test_the_table_reads_the_wanted_half(self):
        rows = [row("all", "a-1", True), row("all", "a-2", False), row("all", "b-1", False, part="dev"),
                row("quiet", "a-1", True, cited=None), row("quiet", "a-2", True, cited=None)]
        with tempfile.NamedTemporaryFile("w", suffix=".jsonl", encoding="utf-8") as file:
            file.write("\n".join(map(json.dumps, rows)))
            file.flush()
            text = run(summarize, file.name, "--time")
        self.assertIn("| all | 1000 | 2 | 0.50 | 0.50 | 0.50 | 10 | 4 | 1 | 8/8 |", text)
        self.assertIn("| quiet | 1000 | 2 | 1.00 | 1.00 | 1.00 | 10 | 4 | 1 | none |", text)
        self.assertIn("| quiet | 1 | 0 | 1.0000 | 1.0000 |", text)
        self.assertIn("| all | 1.5 | 1.5 |", text)


if __name__ == "__main__":
    unittest.main()
