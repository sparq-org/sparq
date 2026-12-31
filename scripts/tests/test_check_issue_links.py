#!/usr/bin/env python3
"""Read-only issue checks, from keyword parsing through the job summary."""
import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

SCRIPT = str(Path(__file__).resolve().parents[1] / "check-issue-links.py")
with mock.patch.dict(os.environ, GITHUB_REPOSITORY="org/my.repo"), mock.patch.object(sys, "path", sys.path[:]):
    checker = runpy.run_path(SCRIPT)


def setUpModule():
    global poison
    offline = mock.patch.object(checker["bot_issues"], "gh", side_effect=AssertionError("unexpected gh"))
    poison = offline.start()
    unittest.addModuleCleanup(offline.stop)


class Text(unittest.TestCase):
    def assertLinks(self, text, closes=(), stays=(), mistakes=0):
        got = checker["links"](text)
        self.assertEqual((got[0], got[1], len(got[2])), (set(closes), set(stays), mistakes), text)

    def test_keywords_and_local_references(self):
        for word in ("close", "closes", "closed", "fix", "fixes", "fixed",
                     "resolve", "resolves", "resolved"):
            self.assertLinks(f"{word} #7", {7})
            self.assertLinks(f"{word.upper()}: #7", {7})
        self.assertLinks("Closes #1, resolves ORG/my.repo#2 and fixed GH-3.\n"
                         "Fix: https://github.com/org/my.repo/issues/4.", {1, 2, 3, 4})

    def test_other_prose_and_other_repositories(self):
        for text in ("See #7", "a prefix #7", "auto-close #7", "Closes other/repo#7", "Closes #N",
                     "Fixes https://github.com/else/my.repo/issues/7", "Fixes org/myXrepo#7",
                     "Closes\n#7", "fixed #7a", "closes the gap in #7", "Fixes #" + "1" * 5000):
            self.assertLinks(text)

    def test_examples_and_quotations(self):
        for example in ("`Closes #7`", "``x `Fixes #7` and Closes #9``", "    Closes #7",
                        "```text\nCloses #7\n```", "~~~~\n~~~\nCloses #7\n~~~~", "<!--\nCloses #7 -->",
                        "> Closes #7", "  > > Addresses #7", '"Fixes #7"', "‘Fixes #7’", "'Fixes #7'",
                        "```Fixes #7```", "<blockquote>Fixes #7</blockquote>", "<code>Fix #7</code>"):
            self.assertLinks(f"{example}\r\nCloses #8", {8})
        self.assertLinks("~~~\n~~~`\nFixes #7\n~~~\nCloses #8", {8})
        self.assertLinks("Fixes `example` #7")
        self.assertLinks("```\nFixes #7")

    def test_each_number_needs_a_keyword(self):
        self.assertLinks("Closes #1, #2 and #3", {1}, {2, 3}, 2)
        for sep in (" & ", " + ", ", and ", " "):
            self.assertLinks(f"Fixes #1{sep}org/my.repo#2", {1}, {2}, 1)
        self.assertLinks("Closes #1, see #2", {1})
        self.assertLinks("Closes #1, #2. Fixes #2", {1, 2})
        self.assertLinks("Closes #1, #2. Addresses #2", {1}, {2})

    def test_negation_and_partial_fixes(self):
        for phrase in ("does not", "doesn't", "can’t", "never", "cannot", "without", "not yet",
                       "partial", "partly", "partially", "part of what", "half of", "not intended to"):
            self.assertLinks(f"This {phrase} fix #1", {1}, mistakes=1)
        for lead in ("This was not tested.", "Not a rewrite\n\n", "Not only", "No tests, but",
                     "This does not affect the API and", "Part of the refactor"):
            self.assertLinks(f"{lead} fixes #1", {1})

    def test_addresses_leaves_open(self):
        self.assertLinks("Addresses #1, org/my.repo#2 and GH-3. Closes #4", {4}, {1, 2, 3})
        self.assertLinks("Addresses https://github.com/org/my.repo/issues/1. Closes #1", {1})


def issue(title="A bug", labels=(), total=0, completed=0, **more):
    return {"title": title, "state": "open", "labels": [{"name": n} for n in labels],
            "sub_issues_summary": {"total": total, "completed": completed}, **more}


class Merge(unittest.TestCase):
    def test_no_live_runner(self):
        self.assertIs(checker["bot_issues"].gh, poison)

    def run_check(self, body, issues, commits=(), base="main", default="main", children=None):
        pull = {"body": body, "title": "Closes #99", "commits": len(commits), "head": {"sha": "b"},
                "base": {"ref": base, "sha": "a", "repo": {"default_branch": default}}}
        pages = [[{"commit": {"message": m}} for m in commits[i:i + 100]]
                 for i in range(0, len(commits), 100)]
        endpoint = "pulls/9/commits"
        if len(commits) > 250:
            endpoint = "compare/a...b"
            pages = [{"commits": page} for page in pages]
        repo = "repos/org/my.repo"
        reads = [mock.call("api", "-X", "GET", f"{repo}/pulls/9"),
                 mock.call("api", "--paginate", "--slurp", f"{repo}/{endpoint}?per_page=100")]
        answers = [json.dumps(pull), json.dumps(pages)]
        for n, item in issues.items():
            reads.append(mock.call("api", "-X", "GET", f"{repo}/issues/{n}"))
            answers.append(item if isinstance(item, Exception) else json.dumps(dict(item, number=n)))
        if children is not None:
            reads.append(mock.call("api", "--paginate", "--slurp", f"{repo}/issues/1/sub_issues?per_page=100"))
            answers.append(json.dumps(children))
        answers.append(AssertionError("Unexpected extra request"))

        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp, "summary")
            summary.write_text("Previous\n")
            output = io.StringIO()
            env = {"GITHUB_STEP_SUMMARY": str(summary), "GITHUB_REPOSITORY": "org/my.repo"}
            with mock.patch.object(checker["bot_issues"], "gh", side_effect=answers) as gh, \
                 mock.patch.dict(os.environ, env), mock.patch.object(sys, "path", sys.path[:]), \
                 mock.patch.object(sys, "argv", [SCRIPT, "9"]), contextlib.redirect_stdout(output), \
                 contextlib.redirect_stderr(output), self.assertRaises(SystemExit) as exit_code:
                runpy.run_path(SCRIPT, run_name="__main__")
            self.assertEqual(gh.call_args_list, reads)
            lines = output.getvalue().splitlines()
            self.assertEqual(summary.read_text(), "Previous\n### Issues\n\n" +
                             "".join(f"- {line}\n" for line in lines))
            return exit_code.exception.code, lines

    def test_effects_use_only_numbers_and_fixed_text(self):
        bad = "\n::error::fake\r\n- *forged* | `x` <h1>"
        self.assertEqual(self.run_check("Closes #1\nAddresses #2" + bad, {1: issue(bad)},
                                        ["Fixes #1" + bad]), (0, ["Closes #1", "Leaves #2 open"]))
        self.assertEqual(self.run_check(None, {}), (0, ["Closes no issue"]))

    def test_commit_pages_and_body_are_independent(self):
        for size in (101, 250, 251):
            messages = ["Fix #2"] + ["docs"] * (size - 3) + ["```\nFix #3", "fix: x\n\nFixes #1"]
            self.assertEqual(self.run_check("Addresses #1", {1: issue(), 2: issue()}, messages),
                             (0, ["Closes #1", "Closes #2"]))
        status, lines = self.run_check(None, {1: issue()}, ["Partly fixes #1, #2"])
        self.assertEqual(status, 1)
        self.assertEqual(len(lines), 4)
        self.assertEqual(lines[:2], ["Closes #1", "Leaves #2 open"])
        self.assertIn("`Addresses #1`", lines[2])
        self.assertIn("`Closes #2`", lines[3])

    def test_protected_issues(self):
        labels = ("kind:epic", "Epic", "NEEDS:USER", "needs:maintainer", "needs:decision", "needs:design")
        for target in (issue("[EPIC] joins"), issue("sq-1: EPIC: joins"), issue(type={"name": "Epic"}),
                       issue(total=3, completed=2), *(issue(labels=[label]) for label in labels)):
            status, lines = self.run_check("Closes #1", {1: target})
            self.assertEqual(status, 1, target)
            self.assertEqual(len(lines), 2)
            self.assertEqual(lines[0], "Closes #1")
            self.assertIn("`Addresses #1`", lines[1])
        self.assertEqual(self.run_check("Addresses #1", {}), (0, ["Leaves #1 open"]))

    def test_missing_summary_checks_sub_issues_directly(self):
        parent = {1: issue(sub_issues_summary=None)}
        closed = [{"state": "closed"}]
        self.assertEqual(self.run_check("Fixes #1", parent, children=[closed])[0], 0)
        status, lines = self.run_check("Fixes #1", parent, children=[closed, [{"state": "open"}]])
        self.assertEqual(status, 1)
        self.assertEqual(len(lines), 2)
        self.assertIn("open sub-issues", lines[1])

    def test_finished_and_already_closed(self):
        self.assertEqual(self.run_check("Closes #1, fixes #2", {
            1: issue("An epic: long story", total=3, completed=3),
            2: issue("[EPIC] x", state="closed")}), (0, ["Closes #1", "#2 is already closed"]))

    def test_missing_and_pr_numbers_do_not_hide_valid_issues(self):
        missing = subprocess.CalledProcessError(1, "gh", output='{"status":"404"}')
        status, lines = self.run_check("Closes #1, fixes #2, resolves #3",
                                       {1: missing, 2: issue(pull_request={}), 3: issue()})
        self.assertEqual(status, 1)
        self.assertEqual(len(lines), 3)
        self.assertEqual(lines[0], "Closes #3")
        self.assertIn("#1 was not found", lines[1])
        self.assertIn("#2 is a pull request", lines[2])

    def test_an_api_failure_is_not_a_missing_issue(self):
        error = subprocess.CalledProcessError(1, "gh", output='{"status":"503"}')
        self.assertEqual(self.run_check("Closes #1", {1: error})[0], 2)

    def test_only_the_default_branch_closes_issues(self):
        status, lines = self.run_check("Closes #1", {}, base="topic\n::error::forged")
        self.assertEqual(status, 1)
        self.assertEqual(len(lines), 2)
        self.assertEqual(lines[0], "Leaves #1 open")
        self.assertIn("default branch", lines[1])
        self.assertEqual(self.run_check("Addresses #1", {}, base="topic"), (0, ["Leaves #1 open"]))
        self.assertEqual(self.run_check("Fix #1", {1: issue()}, base="next", default="next"),
                         (0, ["Closes #1"]))


if __name__ == "__main__":
    unittest.main()
