#!/usr/bin/env python3
"""Tests of scripts/model_tags.py: what a line looks like without its model tag."""

from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import model_tags  # noqa: E402

# Before and after. None: the line goes.
LINES = [
    ("// [OPUS-4.8] a comment", "// a comment"),
    ("    /// [GPT-6 Astra] a doc comment", "    /// a doc comment"),
    ("# [FABLE-5] (sq-x.2) a comment", "# (sq-x.2) a comment"),
    ("/* [OPUS-5] a comment */", "/* a comment */"),
    ("<!-- [OPUS-4.8] sq-x: a remark", "<!-- sq-x: a remark"),
    ("// [OPUS-4.8]", None),
    ("/// `[OPUS-4.8]`", None),
    ("text. <!-- [GPT-5.6] --> More.", "text. More."),
    ("a: 0; /* [GPT-5.6] */", "a: 0;"),
    ("a: 0,        // [OPUS-4.8]", "a: 0,"),
    ("# A register (sq-x) — [OPUS-4.8]", "# A register (sq-x)"),
    ("<!-- [GPT-5.6] -->", None),
    ("The end of a sentence. [OPUS-4.8]", "The end of a sentence."),
    ("     one line of a longer remark. [OPUS-5] -->", "     one line of a longer remark. -->"),
    ("     [OPUS-4.8] -->", "     -->"),
    ("Strongest last. `[OPUS-4.8]`", "Strongest last."),
    ("> 🤖 **SPARQ agent** [OPUS-4.8]. The harness", "> 🤖 **SPARQ agent**. The harness"),
    ("**Author:** SPARQ agent 🤖 [OPUS-5] · **Date:** today", "**Author:** SPARQ agent 🤖 · **Date:** today"),
    ("| legal. [OPUS-4.8] | HIGH |", "| legal. | HIGH |"),
    ("is **resolved** ([OPUS-4.8], sq-x.26)", "is **resolved** (sq-x.26)"),
    ("is **resolved** ([OPUS-4.8]);", "is **resolved**;"),
    ("closed (sq-x, [OPUS-4.8]).", "closed (sq-x)."),
    ("closed (sq-x [OPUS-4.8])", "closed (sq-x)"),
    ("clients (GS-3 — [OPUS-4.8], sq-x; [GPT-5.6], sq-y)", "clients (GS-3 — sq-x, sq-y)"),
    ("([OPUS-4.8] reviews 12/13)", "(reviews 12/13)"),
    ("# [OPUS-4.8 sq-x] the market", "# (sq-x) the market"),
    ('"role": "[FABLE-5 sq-x, correcting the stub] `a` is", ', '"role": "(sq-x, correcting the stub) `a` is", '),
    ('"note": "[OPUS-5.5] a note",', '"note": "a note",'),
    ('test("[SONNET-4.6] sq-x: works", () => {', 'test("sq-x: works", () => {'),
    ("**[SONNET-4.6] Status: done", "**Status: done"),
    ("(sq-x) [SONNET-4.6] — a view", "(sq-x) — a view"),
    ("// [OPUS-4.8] — a view", "// a view"),
    ("(sq-x) / [FABLE-5] (sq-y) One", "(sq-x) / (sq-y) One"),
    ("the `[OPUS-5] sq-x` block", "the `sq-x` block"),
    ("a hard break. [OPUS-5]  ", "a hard break.  "),
    ("see [GPT-5.6](https://example.org/). [OPUS-5]", "see [GPT-5.6](https://example.org/)."),
]
# These stay as they are, for a person to look at.
UNCLEAR = [
    "// [FABLE-5]-authored data",
    '"authored_by": "[OPUS-5.5]",',
    "code carries the `[OPUS-4.8]` marker",
    "agents write `[OPUS-4.8]` + a trailer",
    "notes tagged `[OPUS-4.8]`.",
    "is met ([OPUS-4.8],",
    "text `[OPUS-4.8]",
]
# These are no tags.
OTHER = ["[GPT-5.3-Codex](https://example.org/)", "[MS-1]", "[SHA-256]", "[OPUS]", "GPT-5.6"]


class Lines(unittest.TestCase):
    def test_a_line_reads_well_without_its_tag(self) -> None:
        for before, after in LINES:
            with self.subTest(before):
                self.assertEqual(model_tags.strip(before + "\n"), "" if after is None else after + "\n")

    def test_an_unclear_line_stays(self) -> None:
        for line in UNCLEAR:
            with self.subTest(line):
                self.assertEqual(model_tags.strip(line), line)
                self.assertTrue(model_tags.ANY.search(line))

    def test_other_brackets_stay(self) -> None:
        for text in OTHER:
            with self.subTest(text):
                self.assertEqual(model_tags.strip(text), text)
                self.assertIsNone(model_tags.ANY.search(text))

    def test_a_mark_behind_the_tag_ends_the_line_before(self) -> None:
        self.assertEqual(
            model_tags.strip("> no guarantee\n> [OPUS-4.8]. No claim\n"), "> no guarantee.\n> No claim\n"
        )
        self.assertEqual(model_tags.strip("implemented\n[OPUS-4.8].\nmore\n"), "implemented.\nmore\n")
        # Here the sentence had its end, and there the lines have nothing to do with each other.
        self.assertEqual(model_tags.strip("> Done.\n> [OPUS-4.8]. No claim\n"), "> Done.\n> No claim\n")
        self.assertEqual(model_tags.strip("let a = 1\n// [OPUS-4.8]. No\n"), "let a = 1\n// No\n")

    def test_a_dash_that_goes_on_with_a_sentence_stays(self) -> None:
        self.assertEqual(model_tags.strip("the plan\n[OPUS-4.8] — now done\n"), "the plan\n— now done\n")
        self.assertEqual(model_tags.strip("The plan.\n[OPUS-4.8] — now done\n"), "The plan.\nnow done\n")

    def test_other_lines_and_line_ends_stay(self) -> None:
        text = "a  \r\n// [OPUS-5] b\r\n\tc \x0c\u2028d\nlast [x]"
        self.assertEqual(model_tags.strip(text), text.replace("[OPUS-5] ", ""))


class Tree(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        subprocess.run(["git", "init", "-q", self.root], check=True)
        for name, text in {
            "new/a.rs": "// [OPUS-4.8] a\n",
            "old/b.rs": "// [OPUS-4.8] b\n",
            "kept/c.rs": "// [OPUS-4.8] c\n",
            "new/bytes.bin": "\0[OPUS-4.8]",
        }.items():
            (self.root / name).parent.mkdir(exist_ok=True)
            (self.root / name).write_text(text)
        (self.root / "new/latin.txt").write_bytes(b"\xe9 [OPUS-4.8]")
        (self.root / "new/link.rs").symlink_to("a.rs")
        subprocess.run(["git", "add", "."], cwd=self.root, check=True)
        for name, value in {"ROOT": self.root, "KEEP": {"kept/": "why"}, "PENDING": ("old/",)}.items():
            patch = mock.patch.object(model_tags, name, value)
            patch.start()
            self.addCleanup(patch.stop)
        self.said: list[str] = []
        patch = mock.patch("builtins.print", lambda line: self.said.append(line))
        patch.start()
        self.addCleanup(patch.stop)

    def test_a_tag_is_wrong_outside_the_lists(self) -> None:
        self.assertEqual(model_tags.check(), 1)
        self.assertEqual(self.said[0], "new/a.rs:1: // [OPUS-4.8] a")
        self.assertIn("1 lines with a model tag", self.said[1])
        self.assertEqual(len(self.said), 2)

    def test_fixing_leaves_a_clean_tree_and_the_kept_files(self) -> None:
        self.assertEqual(model_tags.fix(["new", "kept"]), 0)
        self.assertEqual((self.root / "new/a.rs").read_text(), "// a\n")
        self.assertEqual((self.root / "kept/c.rs").read_text(), "// [OPUS-4.8] c\n")
        self.assertEqual((self.root / "new/bytes.bin").read_bytes(), b"\0[OPUS-4.8]")
        self.assertTrue((self.root / "new/link.rs").is_symlink())
        self.assertEqual(model_tags.check(), 0)

    def test_a_clean_folder_leaves_the_list(self) -> None:
        self.assertEqual(model_tags.fix(["."]), 0)
        self.said.clear()
        self.assertEqual(model_tags.check(), 0)
        self.assertEqual(
            self.said,
            [
                "old/ has no tags any more: take it out of PENDING in scripts/model_tags.py",
                "no new model tags; 0 files still have old ones",
            ],
        )

    def test_an_unclear_line_is_reported(self) -> None:
        (self.root / "new/a.rs").write_text("// [OPUS-4.8]-authored\n")
        self.assertEqual(model_tags.fix(["new"]), 1)
        self.assertEqual(self.said, ["0 files changed", "by hand: new/a.rs:1: // [OPUS-4.8]-authored"])


if __name__ == "__main__":
    unittest.main()
