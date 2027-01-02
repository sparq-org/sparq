"""Offline fixtures for grading, accounting and adoption decisions."""

import contextlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "bench/terse"))
import grade
import make_schema_card
import tokens
import verdict


class TerseTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def write(self, name, value):
        path = self.root / name
        path.write_text(json.dumps(value))
        return str(path)

    def test_query_rows(self):
        def query(tsv):
            with patch.object(grade, "sh", return_value=(0, tsv, "")):
                return grade.run_query("cli", "data", "query")

        self.assertEqual(query("?x\n"), (True, frozenset()))
        self.assertNotEqual(query("?x\n\n"), query("?x\n"))
        self.assertEqual(query("?x\t?y\n1\t2\n"), query("?y\t?x\n2\t1\n"))
        self.assertNotEqual(query("?x\t?y\n1\t2\n"), query("?y\t?x\n1\t2\n"))
        for tsv in ("", "?x\t?y\n1\n", "?x\n1"):
            with self.subTest(tsv=tsv):
                self.assertFalse(query(tsv)[0])

    def test_schema_failure(self):
        with patch.object(grade, "sh", return_value=(1, "", "error")), self.assertRaises(RuntimeError):
            grade.load_schema_terms("cli", "data")

    def test_card_failure(self):
        failed = subprocess.CompletedProcess([], 1, "", "error")
        with patch.object(subprocess, "run", return_value=failed), self.assertRaises(RuntimeError):
            make_schema_card.q("cli", "data", "query")

    def grades(self, expansion, gold_ok=True, concepts=None):
        tasks = [{"id": "t", "stratum": "negative" if not concepts else "multi-hop",
                  "gold_sparql": "gold", "concepts": concepts or {}}]
        refs = {"t": {"A": "plain", "B": "keyword", "C": 'V("x")'}}
        out = self.root / "out"
        with (
            patch.object(grade, "load_schema_terms", return_value=set()),
            patch.object(grade, "run_query", side_effect=lambda c, d, q: (q == "gold" and gold_ok, set())),
            patch.object(grade, "transpile", return_value=expansion),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            grade.main(["grade", "--cli", "cli", "--data", "d", "--expand", "e",
                        "--tasks", self.write("tasks", tasks), "--refs", self.write("refs", refs),
                        "--out", str(out)])
        return json.loads(out.read_text())

    def test_gold_failure(self):
        with self.assertRaises(RuntimeError):
            self.grades({"ok": False}, gold_ok=False)

    def test_failed_answers(self):
        for expansion in ({"ok": False, "error": "unknown keyword"},
                          {"ok": True, "canonical_sparql": "bad"}):
            with self.subTest(expansion=expansion):
                rows = self.grades(expansion)
                self.assertEqual([r["answer_correct_f1"] for r in rows], [0, 0, 0])
                self.assertEqual(rows[2]["resolution_correctness"], 0)
        c = self.grades({"ok": False, "error": 'V("x") not bound (absent); candidates: []'})[2]
        self.assertEqual((c["resolution_correctness"], c["answer_correct_f1"]), (1, 1))

    def test_resolution(self):
        resolution = {"phrase": "x", "iri": "iri"}
        expansion = {"ok": True, "canonical_sparql": "q", "resolutions": [resolution]}
        self.assertEqual(self.grades(expansion)[2]["resolution_correctness"], 0)
        expansion["resolutions"].append(resolution)
        self.assertEqual(self.grades(expansion, concepts={"x": "iri", "y": "other"})[2]
                         ["resolution_correctness"], 0.5)

    def test_transcript(self):
        path = self.root / "agent-one.jsonl"
        tag = json.dumps({"type": "user", "text": "[TERSE task=t arm=A]"}) + "\n"
        usage = {"input_tokens": 10, "cache_read_input_tokens": 10, "cache_creation_input_tokens": 4}
        line = json.dumps({"type": "assistant", "message": {"usage": usage}}) + "\n"
        path.write_text(tag + line)
        self.assertEqual(tokens.mine_transcripts(str(self.root))[0]["eff_input_tokens"], 16)
        for bad in ("", line + "{", line + '{"type":"assistant"}',
                    line.replace('"input_tokens": 10', '"input_tokens": null'),
                    line.replace('"input_tokens": 10', '"input_tokens": -1')):
            path.write_text(tag + bad)
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                tokens.mine_transcripts(str(self.root))

    def verdict(self, n=30, change=lambda t, g: None):
        tasks = [{"id": str(i)} for i in range(n)]
        tok = [dict(arm=a, task=t["id"], eff_input_tokens=100 if a == "A" else 80,
                    fidelity="full-session-transcript") for t in tasks for a in "AB"]
        grades = [dict(arm=r["arm"], task=r["task"], parses=True, grounded=True,
                       answer_correct_f1=1) for r in tok]
        change(tok, grades)
        out = self.root / "verdict"
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            status = verdict.main(["verdict", "--tasks", self.write("tasks", tasks),
                                   "--tokens", self.write("tokens", tok),
                                   "--grades", self.write("grades", grades), "--out", str(out)])
        if status:
            return None
        return json.loads(out.read_text())["levers"]

    def test_partial_answer(self):
        self.assertEqual(grade.f1(frozenset("ab"), frozenset("bc")), 0.5)

    def test_significance(self):
        with patch.object(verdict, "wilcoxon_signed_rank_p", return_value=0.05):
            self.assertFalse(self.verdict()[0]["token_win"])
        with patch.object(verdict, "bootstrap_median_ci", return_value=(0, 20)):
            self.assertFalse(self.verdict()[0]["token_win"])

        def proxy(tok, grades):
            for row in tok:
                row.update(fidelity="input-authoring-proxy", eff_input_tokens_no_card=70)

        self.assertFalse(self.verdict(change=proxy)[0]["token_win"])

    def test_bar(self):
        keyword, other = self.verdict()
        self.assertTrue(keyword["recommend_adopt"])
        self.assertTrue(other["skipped"])
        self.assertFalse(self.verdict(29)[0]["token_win"])
        self.assertFalse(self.verdict(change=lambda t, g: g[1].update(grounded=False))[0]["recommend_adopt"])

    def test_wrong_resolution_blocks_adoption(self):
        def wrong(tok, grades):
            for row in tok + grades:
                if row["arm"] == "B":
                    row.update(arm="C", resolution_correctness=1)
            grades[1]["resolution_correctness"] = 0

        lever = self.verdict(change=wrong)[1]
        self.assertTrue(lever["token_win"])
        self.assertFalse(lever["recommend_adopt"])

    def test_invalid_pairs(self):
        for change in (lambda t, g: t.pop(), lambda t, g: g.clear(),
                       lambda t, g: t.append(t[0]), lambda t, g: g.append(g[0]),
                       lambda t, g: t[1].update(fidelity="input-authoring-proxy"),
                       lambda t, g: t[1].update(eff_input_tokens=float("nan"))):
            with self.subTest(line=change.__code__.co_firstlineno):
                self.assertIsNone(self.verdict(change=change))


if __name__ == "__main__":
    unittest.main()
