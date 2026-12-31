#!/usr/bin/env python3
"""The one side job leaves out only what a change cannot affect (scripts/side_checks.py).

Two mistakes would make it green with nothing checked: a change that is read wrongly, and a
check whose `# needs:` is too narrow. The first is tested here over real merges, and every way
to fail to read one must run everything. For the second, the runner fails a check that opens
a file its `# needs:` does not cover, which is tested here too.

Standard library and PyYAML, no network.
"""
from __future__ import annotations

import contextlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _side_checks  # noqa: E402
from _side_checks import side_checks  # noqa: E402
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()
DOC = yaml.safe_load(_side_checks.WORKFLOW.read_text(encoding="utf-8"))
LIST = _side_checks.commands(DOC)


def chosen(*paths: str, deletes: bool = False) -> set[str]:
    """The commands of the real list that a change to these paths runs."""
    plan = side_checks.Plan(paths=paths, deletes=deletes)
    return {c.line for c in LIST
            if not c.in_ci_fast and (c.needs is None or plan.reaches(c.needs))}


#: What the workflow installs, by a name in the step that does, and what uses it: a word that
#: starts a command, or a way in which a script says that it cannot do without.
TOOLS = {
    "typos": r"(?m)(^|\| )typos |command -v typos",
    "lychee": r"(?m)^lychee |command -v lychee|side_checks\.py external-links",
    "actionlint": r"(?m)^ *actionlint -",
    "tomlkit": r"(?i)needs tomlkit",
}


class Folder(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.base = Path(folder.name)
        self.temp = self.base / "temp"
        self.temp.mkdir()
        self.set_env(RUNNER_TEMP=str(self.temp), GITHUB_OUTPUT=str(self.base / "output"),
                     GITHUB_STEP_SUMMARY=str(self.base / "summary"))

    def set_env(self, **values: str) -> None:
        change = mock.patch.dict(os.environ, values)
        change.start()
        self.addCleanup(change.stop)

    def main(self, *args: str) -> tuple[int, str]:
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = side_checks.main(list(args))
        return code, out.getvalue()


class ReadingTheChange(Folder):
    """Over the merge that GitHub checks out for a pull request."""

    def setUp(self):
        super().setUp()
        self.root = self.base / "repo"
        self.root.mkdir()
        self.git("init", "-q", "-b", "main")
        for path in ("crates/a/src/lib.rs", "docs/a.md", "docs/b.md", "site/page.tsx"):
            self.write(path, f"{path}\n" * 20)
        (self.root / "docs/link.md").symlink_to("a.md")
        self.commit("base")

    def git(self, *args: str) -> str:
        return subprocess.run(
            ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false",
             *args], cwd=self.root, check=True, capture_output=True, text=True).stdout.strip()

    def write(self, path: str, text: str = "x\n") -> None:
        (self.root / path).parent.mkdir(parents=True, exist_ok=True)
        (self.root / path).write_text(text)

    def commit(self, name: str) -> None:
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", name)

    def merge(self, change) -> None:
        self.git("checkout", "-q", "-b", "change")
        change()
        self.commit("change")
        self.git("checkout", "-q", "main")
        self.write("crates/moved_on_main.rs")
        self.commit("main moved on")
        self.git("merge", "-q", "--no-ff", "-m", "merge", "change")

    def plan(self, event: str = "pull_request", sha: str | None = None) -> side_checks.Plan:
        self.set_env(GITHUB_EVENT_NAME=event, GITHUB_SHA=sha or self.git("rev-parse", "HEAD"))
        return side_checks.make_plan(self.root)

    def test_the_paths_are_those_of_the_pull_request_only(self):
        name = 'crates/a/src/é "quoted"\n.rs'
        self.merge(lambda: (self.write(name), self.write("docs/a.md", "new\n")))
        self.assertEqual(self.plan(), side_checks.Plan(paths=(name, "docs/a.md")))

    def test_a_name_that_is_not_utf_8_is_a_path_like_any_other(self):
        name = os.fsdecode(b"docs/\xff.md")
        self.merge(lambda: self.write(name))
        plan = self.plan()
        self.assertEqual(plan, side_checks.Plan(paths=(name,)))
        with mock.patch.object(side_checks, "make_plan", lambda: plan):
            self.assertEqual(self.main("plan")[0], 0)
        self.assertEqual(side_checks.load_plan(), plan)

    def test_every_event_but_a_pull_request_runs_everything(self):
        self.merge(lambda: self.write("docs/a.md"))
        for event in ("merge_group", "workflow_dispatch", "push", ""):
            with self.subTest(event):
                self.assertTrue(self.plan(event).everything)

    def test_a_batch_of_the_merge_queue_is_read_like_a_pull_request(self):
        self.merge(lambda: self.write("docs/a.md"))
        for ref, plan in (("refs/heads/claude/merge-batch-1", side_checks.Plan(paths=("docs/a.md",))),
                          ("refs/heads/main", None), ("refs/heads/claude/merge-queue-state", None)):
            with self.subTest(ref):
                self.set_env(GITHUB_REF=ref)
                self.assertEqual(self.plan("push"), plan or side_checks.Plan(
                    everything="the event is push, not a pull request"))
                self.assertTrue(self.plan("workflow_dispatch").everything)

    def test_a_checkout_that_is_not_the_merge_runs_everything(self):
        self.merge(lambda: self.write("docs/a.md"))
        self.assertFalse(self.plan().everything)
        self.assertTrue(self.plan(sha="0" * 40).everything)
        # A repeated run names the new merge. GITHUB_SHA is still the original one.
        self.set_env(REFRESHED_MERGE=self.git("rev-parse", "HEAD"))
        self.assertEqual(self.plan(sha="0" * 40), side_checks.Plan(paths=("docs/a.md",)))
        self.set_env(REFRESHED_MERGE="0" * 40)
        self.assertTrue(self.plan().everything)
        self.set_env(REFRESHED_MERGE="")
        self.assertFalse(self.plan().everything, "a first run has no new merge")
        self.git("checkout", "-q", "change")
        self.assertTrue(self.plan().everything, "one parent")

    def test_a_change_with_no_path_runs_everything(self):
        self.merge(lambda: None)
        self.assertTrue(self.plan().everything)

    def test_a_folder_that_is_no_repository_runs_everything(self):
        self.set_env(GITHUB_EVENT_NAME="pull_request", GITHUB_SHA="0" * 40)
        self.assertTrue(side_checks.make_plan(self.temp).everything)

    def test_a_path_no_list_knows_runs_everything(self):
        for path in ("Cargo.toml", "new-directory/a.txt", ".new", "crates.md/x", "Dockerfile"):
            with self.subTest(path):
                raw = "\0".join([f":100644 100644 {'a' * 40} {'b' * 40} M", "docs/a.md",
                                 f":000000 100644 {'0' * 40} {'b' * 40} A", path, ""])
                with self.assertRaises(side_checks.Unreadable):
                    side_checks.read_change(raw)

    def test_a_diff_that_is_not_understood_runs_everything(self):
        good = f":100644 100644 {'a' * 40} {'b' * 40} M\0docs/a.md\0"
        self.assertEqual(side_checks.read_change(good).paths, ("docs/a.md",))
        for raw in ("", "\0", good[:-1], good + good[:60], good.replace(" M", " U"),
                    good.replace(" M", " R100"), good.replace("docs/a.md", ""), "docs/a.md\0"):
            with self.subTest(raw), self.assertRaises(side_checks.Unreadable):
                side_checks.read_change(raw)

    def test_a_change_to_what_decides_runs_everything(self):
        for path in side_checks.DECIDING:
            with self.subTest(path):
                self.assertTrue((_side_checks.ROOT / path).is_file())
                raw = f":100644 100644 {'a' * 40} {'b' * 40} M\0{path}\0"
                self.assertTrue(side_checks.read_change(raw).everything)

    def test_what_a_link_can_point_at_and_is_gone_starts_the_markdown_tools(self):
        def retarget():
            (self.root / "docs/link.md").unlink()
            (self.root / "docs/link.md").symlink_to("b.md")

        def rename():
            self.git("mv", "site/page.tsx", "site/other.tsx")

        for name, change in (("deleted", lambda: (self.root / "site/page.tsx").unlink()),
                             ("renamed", rename), ("a link that moves", retarget)):
            with self.subTest(name):
                self.setUp()
                self.merge(change)
                plan = self.plan()
                self.assertFalse(plan.everything)
                self.assertTrue(plan.deletes and plan.reaches(["docs"]))
                self.assertTrue(plan.reaches(["deletions"]))
                self.assertFalse(plan.reaches(["tools"]))

    def test_plan_tells_the_steps_and_the_runner(self):
        self.merge(lambda: self.write("site/page.tsx"))
        plan = self.plan()
        with mock.patch.object(side_checks, "make_plan", lambda: plan):
            self.assertEqual(self.main("plan")[0], 0)
        self.assertEqual((self.base / "output").read_text().split(),
                         ["tools=false", "docs=false", "site=true", "deletions=false", "workflows=false",
                          "dependencies=false"])
        self.assertEqual(side_checks.load_plan(), side_checks.Plan(paths=("site/page.tsx",)))

    def test_a_plan_that_cannot_be_loaded_runs_everything(self):
        good = {"everything": "", "paths": ["docs/a.md"], "deletes": False}
        file = self.temp / "side-checks.json"
        for text in (None, "", "{", "[]", json.dumps(good | {"paths": []}), "{}",
                     json.dumps({"everything": "", "paths": ["docs/a.md"]})):
            with self.subTest(text):
                file.unlink(missing_ok=True)
                if text is not None:
                    file.write_text(text)
                self.assertTrue(side_checks.load_plan().everything)
        file.write_text(json.dumps(good))
        self.assertFalse(side_checks.load_plan().everything)
        del os.environ["RUNNER_TEMP"]
        self.assertTrue(side_checks.load_plan().everything)


class Running(Folder):
    def setUp(self):
        super().setUp()
        self.change("crates/a/src/lib.rs")

    def change(self, *paths: str) -> None:
        (self.temp / "side-checks.json").write_text(
            json.dumps({"everything": "", "paths": paths, "deletes": False}))

    def run_list(self, text: str) -> tuple[int, str]:
        file = self.base / "list"
        file.write_text(text)
        return self.main("run", str(file))

    def test_a_comment_covers_the_commands_up_to_the_next_blank_line(self):
        code, out = self.run_list("""
            echo always
            # needs: docs
            echo mark''down
            echo mark''down too

            # Words about the next command.
            # needs: tools
            # needs: crates/*/src/** site/**
            echo cr''ate
            # need: docs
            echo mis''spelt

            # needs: crates/*
            echo one'' level
            echo still'' one level

            echo last''
        """)
        ran = re.findall(r"(?m)^(always|markdown.*|crate|misspelt|one level|still.*|last)$", out)
        self.assertEqual(code, 0)
        self.assertEqual(sorted(ran), ["always", "crate", "last", "misspelt"])
        self.assertIn("4 ran, 0 failed, 4 not run", out)

    def test_a_failure_fails_the_step_and_hides_no_other(self):
        code, out = self.run_list("echo one; exit 3\nfalse | cat\necho fi''ne\nno-such-command\n"
                                  "echo why'' >&2; exit 1\n")
        self.assertEqual(code, 1)
        for line in ("::error::echo one; exit 3 (exit 3)", "::error::false | cat (exit 1)",
                     "::error::no-such-command (exit 127)", "\nfine\n", "\nwhy\n", "5 ran, 4 failed"):
            self.assertIn(line, out)

    def test_what_ci_fast_runs_is_left_to_it_on_a_pull_request_only(self):
        text = ("# on a pull request: ci-fast\necho th''ere\n\n"
                "# on a pull request: ci-fats\necho he''re\n")
        for event, here in (("pull_request", ["here"]), ("merge_group", ["here", "there"]),
                            ("workflow_dispatch", ["here", "there"]), ("", ["here", "there"]),
                            ("push", ["here"])):
            with self.subTest(event):
                self.set_env(GITHUB_REF="refs/heads/claude/merge-batch-2")
                self.set_env(GITHUB_EVENT_NAME=event)
                code, out = self.run_list(text)
                self.assertEqual((code, sorted(re.findall(r"(?m)^(?:t?here)$", out))), (0, here))
                self.assertIn(f"{len(here)} ran, 0 failed, {2 - len(here)} not run", out)

    def test_a_command_may_go_on_in_the_next_line(self):
        code, out = self.run_list("echo a \\\n  b \\\n  c\n")
        self.assertEqual((code, "\na b c\n" in out), (0, True))

    def test_a_list_that_cannot_be_read_is_no_success(self):
        for text in ("", "# needs: tools\n", "echo a \\\n", "# needs: crates/[a]/**\necho a\n",
                     "# needs: a?\necho a\n"):
            with self.subTest(text), self.assertRaises(ValueError):
                self.run_list(text)

    def test_everything_runs_when_there_is_no_plan(self):
        (self.temp / "side-checks.json").unlink()
        self.assertIn("1 ran, 0 failed, 0 not run", self.run_list("# needs: docs\ntrue\n")[1])

    def test_commands_run_side_by_side(self):
        wait = "until [ -e {} ]; do sleep 0.01; done"
        a, b = self.base / "a", self.base / "b"
        with mock.patch.object(os, "cpu_count", lambda: 2):
            code, _ = self.run_list(f"touch {a}; timeout 20 bash -c '{wait.format(b)}'\n"
                                    f"touch {b}; timeout 20 bash -c '{wait.format(a)}'\n")
        self.assertEqual(code, 0)

    def test_a_check_that_reads_what_would_not_start_it_fails(self):
        read = "python3 -c \"open('README.md'); open('docs/release.md')\"\n"
        for needs, code in (("", 0), ("# needs: crates/** *.md docs/**\n", 0),
                            ("# needs: crates/** docs\n", 0), ("# needs: crates/** *.md\n", 1),
                            ("# needs: crates/** docs/**\n", 1)):
            with self.subTest(needs):
                got, out = self.run_list(needs + read)
                self.assertEqual(got, code, out)
                self.assertEqual("It opened files" in out, bool(code))
        # The folders of the CI scripts count too, and a module that is compiled already.
        for path, needs, code in ((".github/dependabot.yml", "workflows", 1),
                                  (".github/dependabot.yml", "tools", 0),
                                  ("ci/post-merge.toml", "ci/path-ownership.toml", 1),
                                  ("ci/post-merge.toml", "ci/*.toml", 0),
                                  # A change to one of these runs everything.
                                  (side_checks.DECIDING[0], "docs", 0), ("Cargo.toml", "docs", 0)):
            with self.subTest(path=path, needs=needs):
                self.assertEqual(
                    self.run_list(f"# needs: crates/** {needs}\npython3 -c \"open('{path}')\"\n")[0], code)
        imports = "python3 -c \"import sys; sys.path[:0] = ['scripts/lib']; import ratchet\"\n"
        self.run_list(imports)
        for needs, code in (("docs", 1), ("scripts/lib/*.py", 0)):
            with self.subTest(imports=needs):
                got, out = self.run_list(f"# needs: crates/** {needs}\n{imports}")
                self.assertEqual((got, " scripts/lib/ratchet.py\n" in out), (code, bool(code)), out)
        # Below a shell and another Python, and with a PYTHONPATH of the job's own.
        self.set_env(PYTHONPATH=str(self.base))
        (self.base / "extra.py").write_text("")
        got, out = self.run_list("# needs: crates/**\npython3 -c \"import extra, subprocess, sys; "
                                 "subprocess.run([sys.executable, '-c', 'open(\\\"README.md\\\")'],"
                                 " check=True)\"\n")
        self.assertEqual((got, "README.md\n" in out), (1, True), out)


class TheRealList(unittest.TestCase):
    TRACKED = subprocess.run(["git", "ls-files", "-z"], cwd=_side_checks.ROOT, check=True,
                             capture_output=True, text=True).stdout.split("\0")[:-1]

    def test_every_pattern_names_something(self):
        patterns = {p for c in LIST for p in c.needs or [] if p not in side_checks.SETS}
        patterns |= {p for group in side_checks.SETS.values() for p in group}
        patterns |= set(side_checks.CONTENT + side_checks.LINKED)
        self.assertEqual([p for p in sorted(patterns)
                          if not any(side_checks.matches(path, [p]) for path in self.TRACKED)], [])

    def test_no_command_swallows_its_failure(self):
        for command in LIST:
            with self.subTest(command.line):
                self.assertNotRegex(command.line, r"\|\||;|(?<!&)&(?!&)|\btrue\b|\btee\b")
        self.assertEqual(len({c.line for c in LIST}), len(LIST), "a command stands twice")

    def test_the_steps_read_only_outputs_that_plan_writes(self):
        text = _side_checks.WORKFLOW.read_text(encoding="utf-8")
        read = re.findall(r"steps\.scope\.outputs\.(\w+)", text)
        self.assertLessEqual({"docs", "tools", "workflows", "dependencies"}, set(read))
        self.assertLessEqual(set(read), set(side_checks.SETS))

    def test_only_a_change_of_the_dependencies_pays_for_their_checks(self):
        for path, pays in (("Cargo.lock", True), ("fuzz/Cargo.lock", True), ("deny.toml", True),
                           ("Cargo.toml", True), ("crates/sparq-core/Cargo.toml", True),
                           ("supply-chain/config.toml", True), ("scripts/ci-new-failure.sh", True),
                           ("crates/sparq-core/src/lib.rs", False), ("docs/release.md", False),
                           ("scripts/side_checks.py", False), ("docs/Cargo.toml.md", False),
                           ("package-lock.json", False), (".github/workflows/ci.yml", False)):
            with self.subTest(path):
                self.assertEqual(side_checks.Plan(paths=(path,)).reaches(["dependencies"]), pays)
        # They are skipped only when `plan` says so, and never on main, where supply-chain.yml runs.
        for step in DOC["jobs"]["quick-gates"]["steps"]:
            if "outputs.dependencies" in step.get("if", ""):
                self.assertEqual(step["if"], "${{ !cancelled() && github.event_name != "
                                 "'workflow_dispatch' && steps.scope.outputs.dependencies != "
                                 "'false' }}")
                self.assertNotIn("continue-on-error", step)

    def test_a_tool_is_installed_for_each_command_that_uses_it(self):
        def outputs(step) -> set[str]:
            return set(re.findall(r"steps\.scope\.outputs\.(\w+)", step.get("if", "")))

        def text_of(line: str) -> str:
            files = [_side_checks.ROOT / f for f in re.findall(r"\S+/test_\S+\.(?:py|sh)", line)]
            own = Path(__file__).resolve()
            return "\n".join([line, *(f.read_text(encoding="utf-8") for f in files
                                      if f.is_file() and f != own)])

        steps = DOC["jobs"]["quick-gates"]["steps"]
        # Suites start node from Python, where no pattern finds it.
        [node] = [step for step in steps if "setup-node" in step.get("uses", "")]
        self.assertNotIn("if", node)
        for tool, use in TOOLS.items():
            [at] = [i for i, step in enumerate(steps)
                    if re.match(rf"Install .*\b{tool}\b", step.get("name", ""))]
            # None: whatever the change.
            users = {c.line: None if c.needs is None else set(c.needs)
                     for c in LIST if re.search(use, text_of(c.line))}
            users |= {step["name"]: outputs(step) or None for step in steps[at + 1:]
                      if step.get("shell") != _side_checks.SHELL and re.search(use, step.get("run", ""))}
            self.assertTrue(users, f"nothing uses {tool}: does the step do anything?")
            for user, needs in users.items():
                with self.subTest(tool=tool, user=user):
                    self.assertIsNotNone(needs, "it always runs, and the tool is not always there")
                    self.assertLessEqual(needs, outputs(steps[at]))

    def test_what_each_kind_of_change_runs(self):
        links = [c.line for c in LIST if c.line.startswith("lychee ")]
        zk = "python3 scripts/tests/test_zk_toolchain_gate.py"
        workflows = "python3 zk/native-composition/vendor-support/test_verify.py"
        executors = "python3 scripts/tests/test_coverage_shards.py"
        scripts = "python3 scripts/tests/test_pr_trigger_policy.py"
        markdown = "python3 scripts/side_checks.py markdownlint"
        signers = "python3 scripts/check-raw-commitment-signers.py"
        self.assertEqual(len(links), 1)
        for paths, run, leave in (
                (["docs/release.md"], [*links, markdown, signers], [zk, executors, scripts]),
                (["crates/sparq-engine/src/exec.rs"], [executors, signers],
                 [zk, *links, markdown, scripts, workflows]),
                (["crates/sparq-engine/README.md"], [executors, *links, markdown], [zk, scripts]),
                (["crates/sparq-zk/src/lib.rs"], [zk, executors], [*links, scripts]),
                (["zk/compose/README.md"], [zk, *links], [scripts]),
                (["scripts/lib/fetch-retry.sh"], [scripts, executors], [*links, workflows]),
                ([".github/workflows/zk-toolchain.yml"], [zk, scripts, workflows], links),
                (["scripts/tests/_yaml_seam.py"], [zk, scripts], links),
                (["_typos.toml"], ["bash scripts/tests/test_typos_allowlist.sh"], [scripts]),
        ):
            with self.subTest(paths):
                got = chosen(*paths)
                self.assertLessEqual(set(run), got)
                self.assertEqual(set(leave) & got, set())
        repo_links = "node --test site/test/repo-links.test.mjs"
        self.assertIn(repo_links, chosen("site/src/app/page.tsx"))
        self.assertIn(repo_links, chosen("crates/sparq-geo/src/lib.rs", deletes=True))
        self.assertIn(scripts, chosen("crates/sparq-bench/src/fuzz.rs", deletes=True))
        self.assertLessEqual({*links}, chosen("site/src/app/page.tsx", deletes=True))


class Markdown(Folder):
    def command(self, *paths: str, advisory: bool = False, everything: str = ""):
        plan = side_checks.Plan(everything=everything, paths=paths)
        return side_checks.markdownlint_command(plan, advisory)

    def test_a_change_is_judged_by_its_files_each_in_one_of_the_two_runs(self):
        paths = ("README.md", "docs/release.md", "bench/zk-compose/README.md",
                 "docs/gone.md", "crates/sparq-core/src/lib.rs")
        self.assertEqual(self.command(*paths)[4:],
                         [".markdownlint-cli2.jsonc", "--no-globs", ":README.md", ":docs/release.md"])
        self.assertEqual(self.command(*paths, advisory=True)[4:],
                         ["advisory.markdownlint-cli2.jsonc", "--no-globs",
                          ":bench/zk-compose/README.md"])
        self.assertIsNone(self.command("docs/gone.md"))

    def test_what_the_settings_ignore_is_not_judged(self):
        for path, advisory in (("crates/sparq-trust/ontologies/zkp-sparql/PROVENANCE.md", False),
                               ("crates/sparq-trust/ontologies/zkp-sparql/PROVENANCE.md", True)):
            with self.subTest(path=path, advisory=advisory):
                self.assertTrue((_side_checks.ROOT / path).is_file())
                self.assertIsNone(self.command(path, advisory=advisory))
        with mock.patch.object(side_checks, "changed_markdown", lambda plan: list(plan.paths)):
            self.assertIsNone(self.command("js/node_modules/a/README.md", advisory=True))
            self.assertEqual(self.command("docs/a.md", "docs/vendor/b/c.md")[-1], ":docs/a.md")

    def test_all_of_it_is_read_on_main_and_with_new_settings(self):
        for plan in (dict(everything="main"), {}):
            paths = ("README.md", ".markdownlint-cli2.jsonc", "advisory.markdownlint-cli2.jsonc")
            self.assertEqual(self.command(*paths, **plan)[4:], [".markdownlint-cli2.jsonc"])
            advisory = self.command(*paths, advisory=True, **plan)[4:]
            self.assertEqual(advisory[1:3], ["--no-globs", "**/*.md"])
            self.assertIn("#crates/**/*.md", advisory)
        self.assertIn("--no-globs", self.command("README.md", "advisory.markdownlint-cli2.jsonc"))

    def test_the_exit_code_is_the_tools(self):
        (self.temp / "side-checks.json").write_text(
            json.dumps({"everything": "", "paths": ["README.md"], "deletes": False}))
        done = subprocess.CompletedProcess([], 1, "README.md:3 MD001/heading Wrong\n")
        with mock.patch.object(subprocess, "run", lambda *_a, **_k: done):
            self.assertEqual(self.main("markdownlint"), (1, "README.md:3 MD001/heading Wrong\n\n"))
            self.assertEqual(self.main("external-links")[0], 1)
            self.assertEqual(self.main("markdownlint", "--advisory"),
                             (0, "No changed markdown here.\n"))
        self.assertIn("Dead web links", (self.base / "summary").read_text())


class Title(Folder):
    def test_which_titles_release_plz_can_read(self):
        for text, code in (("feat: x", 0), ("fix(ci)!: x", 0), ("perf(sparq-core): x", 0),
                           ("feat!: x", 0), ("revert: feat: x", 0), ("design: x", 1), ("feat x", 1),
                           ("feat:x", 1), ("feat: ", 1), ("Feat: x", 1), ("feat(): x", 1),
                           (" feat: x", 1), ("", 1), ("featured: x", 1)):
            with self.subTest(text):
                self.set_env(PR_TITLE=text)
                got, out = self.main("title")
                self.assertEqual((got, out.startswith("::warning::")), (code, bool(code)))
        self.assertIn("### Title (advisory)", (self.base / "summary").read_text())


if __name__ == "__main__":
    unittest.main()
