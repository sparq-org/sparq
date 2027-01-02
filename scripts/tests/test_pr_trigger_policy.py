#!/usr/bin/env python3
"""Which workflows may run on a pull request, and what the rest must do instead.

The org has a fixed pool of runners. Branch protection requires `ci-fast` and
the local queue also waits for `docs-quality` when it runs.
The heavy informational lanes run on main
after merges, one run for several of them (ci/post-merge.toml, scripts/post_merge_batch.py), and
this file is the policy that stops that queue growing back unnoticed:

  * ALLOWED_ON_PULL_REQUEST is the complete list, each entry with the reason it earned a
    place. Adding a `pull_request:` trigger to any other workflow fails here.
  * Every suite in ci/post-merge.toml has a `workflow_dispatch` trigger, which starts it on main
    and lets an author run it on a branch before merging; no push trigger for main; and a
    concurrency group that never cancels a run already going on main. ON_EVERY_PUSH is the
    complete list of what a push to main still starts.
  * The table must list every path that a suite's `pull_request` leg lists — otherwise narrowing
    the pull-request filter would also narrow what main sees.
  * Every job a merge starts waits for one of LANE_COUNT runner lanes, so the suites
    of a merge cannot hold the runners the next pull request needs. OUTSIDE_THE_LANES is
    the complete list of exceptions. ci-main's short jobs take turns the same way, in
    groups of their own. The daily checks have DAILY_LANES to themselves.
  * No job of a pull request may wait in a concurrency group that anything else uses, except
    that the long suites in PULL_REQUEST_LANES wait for the same job of other pull requests.

Run: python3 scripts/tests/test_pr_trigger_policy.py
"""
from __future__ import annotations

import copy
from fnmatch import fnmatch
import math
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts"), str(ROOT / "scripts" / "tests")]
import main_health  # noqa: E402
import nightly_alert  # noqa: E402
from lib import post_merge  # noqa: E402
import _side_checks  # noqa: E402
from _yaml_seam import workflow_loader, workflow_paths, yaml_or_local_skip  # noqa: E402
from test_ci_new_failure import COMMANDS, COUNTS  # noqa: E402

yaml = yaml_or_local_skip()
WorkflowLoader = workflow_loader(yaml)
WORKFLOWS = ROOT / ".github" / "workflows"

# Every workflow that may start on a pull request, and why.
ALLOWED_ON_PULL_REQUEST = {
    "mutants-diff.yml": "before review only: sample changed core lines for missing assertions, "
                        "one advisory job capped at ten minutes",
    "ci-fast.yml": "the one required check; docs/branch-protection.md",
    "docs-quality.yml": "the one side job: every check that needs no compiler, each only when "
                        "the change has a path it reads; the merge queue waits for it",
    "pr-title.yml": "the title and which issues the PR would close, after an edit of them",
    "site-preview.yml": "publishes the preview a reviewer opens",
    "bench.yml": "no-ops unless the pull request carries the `bench` label",
    "zk-toolchain.yml": "the forge suite: a wrongly ACCEPTED proof must not merge",
    "zk-exact-evaluator.yml": "the harness guards, and the receipt verifier's tests when it changes",
    "js.yml": "the ZK packages' own tests when one changes: ci-fast runs no JavaScript",
    "proof-methods.yml": "its own workspace only, which ci-fast does not build",
    # Kept on pull requests deliberately, each for a reason that is not queue time:
    "codeql.yml": "operationally disabled (docs/branch-protection.md): it claims no runner "
                  "on any trigger today, and PR code scanning is the posture the ruleset's "
                  "code_scanning rule assumes if it is ever re-enabled",
}

# The suites that run on main after merges: ci/post-merge.toml. It must name every suite of the
# release gate (scripts/main_health.py's SUITES), these and the daily checks, so that none drops
# out unnoticed.
TABLE = post_merge.suites()
BESIDES_THE_RELEASE_SUITES = frozenset({
    "bench.yml", "container-scan.yml", "deploy-lint.yml",
    "deploy-terraform-lint.yml", "docs-quality.yml", "lws-container.yml", "pages.yml",
    "pkg-ingest.yml",
    "supply-chain.yml", "vectorized-feature-off.yml"})
# The long checks that no release waits for, with the hours between two runs.
DAILY_CHECKS = dict.fromkeys((
    "asan.yml", "ci.yml", "datalog-souffle.yml", "differential.yml", "differential-update.yml",
    "feature-matrix.yml", "formal-verification.yml", "fuzz.yml", "kani.yml", "metamorph.yml",
    "miri.yml", "nightly-full-sweep.yml", "shacl-diff-fuzz.yml"), 24) | {
        "feature-docs.yml": 168, "mutants.yml": 672}
# What a daily check reads although no step names it: the build setup, for each that lists paths,
# and the data of its tests.
BUILD_SETUP = frozenset({
    "crates/**", "vendor/**", "Cargo.toml", "Cargo.lock", "rust-toolchain*", ".cargo/**"})
DATA_READ = {
    "asan.yml": {"bench/qlever-olympics/**"},
    "fuzz.yml": {"fuzz/**", "bench/differential-divergences.json"},
    "differential.yml": {"bench/differential-divergences.json"},
    "differential-update.yml": {"bench/differential-divergences.json"},
    "formal-verification.yml": {".github/workflows/kani.yml"},
    "kani.yml": {"ci/formal-verification.toml"},
}
# Every job of a daily check that has a condition. A job that never runs reports nothing, so a new
# condition needs a look at both kinds of run: the one post-merge.yml starts and a person's.
BY_A_PERSON = f"github.actor != '{post_merge.BOT}'"
DAILY_CONDITIONS = {
    "ci.yml:coverage-floors": BY_A_PERSON,
    "ci.yml:coverage-measure": BY_A_PERSON,
    "ci.yml:coverage-engine-run": BY_A_PERSON,
    "ci.yml:coverage-engine-merge": "needs.coverage-engine-run.result == 'success'",
    "ci.yml:coverage": f"always() && {BY_A_PERSON}",
    "feature-matrix.yml:opt-in-features": "needs.setup.outputs.legs != '0'",
    "formal-verification.yml:kani": "needs.fv-select.outputs.any == 'true'",
    "nightly-full-sweep.yml:push-refreshed-baselines":
        "github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main' && "
        "inputs.refresh_visual_baselines",
    "nightly-full-sweep.yml:tauri-smoke-other-os": "needs.config.outputs.mode == 'full'",
}
# The workflows that still start on every push to main, and why.
ON_EVERY_PUSH = {
    "post-merge.yml": "starts the suites that are due",
    "release-plz.yml": "tags the version commit when its suites pass",
    "codeql.yml": "operationally disabled, as above",
}
# Every workflow with a schedule. Each looks for something that changes outside this repository;
# any other would only repeat its last run, so it belongs in ci/post-merge.toml instead.
KEEPS_A_SCHEDULE = {
    "container-scan.yml": "advisories against the packages of the base image",
    "release-train.yml": "checks the release interval, PR reviews and registry outcomes",
    "supply-chain.yml": "advisories against the dependencies",
    "notation3tests.yml": "the suite it runs is the newest commit of another repository",
    "codeql.yml": "operationally disabled, as above; else GitHub's newest queries",
    "dependency-monitoring.yml": "new advisories and unmaintained dependencies",
    "post-merge.yml": "the clock of the suites in ci/post-merge.toml",
    "scorecard.yml": "the repository's settings on GitHub, and the scorer's own rules",
    "slsa-builder-pin-review.yml": "newer releases of the pinned builder",
}
# Inputs whose default is not empty. post-merge.yml sets none, so its run has these too.
DEFAULT_INPUTS = {
    ("shacl-diff-fuzz.yml", "count"): "2000",
    # A person's dispatch: the run that post-merge.yml starts does not look at them.
    ("nightly-full-sweep.yml", "mode"): "smoke",
    ("nightly-full-sweep.yml", "force_fail_categories"): "none",
}

# How many runners the post-merge suites may hold together. A lane is a job-level concurrency
# group that every workflow shares, so it runs one job at a time. This is the one place that
# declares the number; to change it, move the jobs between lanes too.
LANE_COUNT = 9
LANE = "post-merge-lane-"
# A Mac job can wait far longer for a machine than it runs, and it holds its lane while it
# waits. So the Mac jobs have one more lane, and no other job may wait behind them.
MAC_LANE = f"{LANE}mac"
LANES = frozenset(f"{LANE}{number}" for number in range(1, LANE_COUNT + 1)) | {MAC_LANE}
# The daily checks take many hours, so they wait only behind each other: a suite that a release
# needs is never behind one, except for a Mac.
DAILY_LANES = frozenset({f"{LANE}4", f"{LANE}9"})
# How many jobs GitHub lets wait in one group. The next one would be cancelled.
QUEUE_LIMIT = 100
# ci-main must answer soon, so its jobs never wait behind the other suites. Its long `test`
# job has its own runner; the short ones take turns in this many groups that only it uses.
CI_MAIN_SHORT_COUNT = 2
CI_MAIN_SHORT = "ci-main-short-"
CI_MAIN_SHORTS = frozenset(
    f"{CI_MAIN_SHORT}{number}" for number in range(1, CI_MAIN_SHORT_COUNT + 1))

# A long suite that no merge waits for, as `<file>:<job>`: on pull requests its runs take turns,
# so that together they hold this many runners and `ci-fast` has the rest.
PULL_REQUEST_LANES = {"zk-toolchain.yml:forge-suite": 3}

# What runs after a merge without waiting for a lane, as `<file>:<job>`, and why. A new job
# in one of these files is not covered by its neighbours' entries.
RELEASE_PLZ = "short, one run at a time, and a release tag must not wait behind a suite"
OUTSIDE_THE_LANES = {
    "ci-main.yml:test": "saves the cache pull requests restore, and is ci-main's longest job",
    "release-plz.yml:release-plz-release": RELEASE_PLZ,
    "pages.yml:deploy": "short, and the workflow's own `pages` group already runs one at a time",
    "nightly-alerts.yml:alert": "reports a failed run",
    "post-merge.yml:start": "one at a time for starts, issue updates and retries",
    "feature-matrix-report.yml:report": "short, and it reports a run that has finished",
    # It would hold a lane for days. `max-parallel` limits it instead: MUTANT_RUNNERS.
    "mutants.yml:mutants-nightly-advisory": "every four weeks, on its own few runners",
}
MUTANT_RUNNERS = 2
# Release suites that can hold a lane for hours: only another of them may wait behind one. (The
# `forge-suite` job has a longer limit than these but does not come near it.)
ALONE_IN_A_LANE = frozenset({
    "zk-toolchain.yml:query-package", "zk-toolchain.yml:query-hosted",
    "zk-exact-evaluator.yml:exact-evaluator"})
# Jobs of those workflows that a merge never starts, and the one event that does. post-merge.yml
# starts the suites by `workflow_dispatch` too, but sets no input.
NOT_STARTED_BY_A_MERGE = {
    "gui.yml:tauri-e2e-probe": "workflow_dispatch",
    "zk-toolchain.yml:query-full": "workflow_dispatch",
    "zk-exact-evaluator.yml:evaluator-guards": "pull_request",
    "zk-exact-evaluator.yml:verifier-tests": "pull_request",
    "nightly-full-sweep.yml:push-refreshed-baselines": "workflow_dispatch",
}


def triggers(doc: dict) -> dict:
    on = doc.get("on", doc.get(True))  # PyYAML reads the key `on` as True.
    return on if isinstance(on, dict) else dict.fromkeys(
        [on] if isinstance(on, str) else on or [])


def documents() -> dict[str, dict]:
    return {path.name: yaml.load(path.read_text(encoding="utf-8"), Loader=WorkflowLoader)
            for path in workflow_paths(WORKFLOWS)}


class PullRequestQueue(unittest.TestCase):
    def test_the_title_and_the_issue_links_are_checked_for_commits_and_for_edits(self):
        docs = documents()
        edited, side = docs["pr-title.yml"], docs["docs-quality.yml"]
        self.assertEqual(triggers(edited), {"pull_request": {"types": ["edited"]}})
        self.assertEqual(triggers(side)["pull_request"], {
            "types": ["opened", "synchronize", "reopened"]})
        for workflow in (edited, side):
            self.assertEqual(workflow["permissions"], {
                "contents": "read", "issues": "read", "pull-requests": "read"})
        self.assertEqual(list(edited["jobs"]), ["validate"])
        job = edited["jobs"]["validate"]
        self.assertEqual(set(job), {"name", "runs-on", "steps"})
        self.assertEqual(job["name"], "conventional-commits (advisory)")
        checkout, title, links = job["steps"]
        self.assertRegex(checkout["uses"], r"^actions/checkout@[0-9a-f]{40}$")
        self.assertEqual(checkout["with"], {"sparse-checkout": "scripts", "persist-credentials": False})
        self.assertEqual({"if", "continue-on-error"} & (set(checkout) | set(title)), set())
        self.assertEqual(links["if"], "always()")
        steps = side["jobs"]["quick-gates"]["steps"]
        for step, command, env in (
                (title, "python3 scripts/side_checks.py title",
                 {"PR_TITLE": "${{ github.event.pull_request.title }}"}),
                (links, 'python3 scripts/check-issue-links.py "$PR"',
                 {"GH_TOKEN": "${{ secrets.GITHUB_TOKEN }}",
                  "PR": "${{ github.event.pull_request.number }}"})):
            [same] = [s for s in steps if s.get("run") == command]
            self.assertEqual((step["run"], step["env"], same["env"]), (command, env, env))
            self.assertEqual(same["if"], "${{ !cancelled() && github.event_name == 'pull_request' }}")
        self.assertNotIn("continue-on-error", {*links, *same})
        self.assertEqual(_side_checks.needs_of("python3 scripts/tests/test_check_issue_links.py", side),
                         ["tools"])

    def test_core_mutation_advice_is_one_bounded_pr_sample(self):
        docs = documents()
        needs = _side_checks.needs_of("python3 scripts/tests/test_mutants_diff.py",
                                       docs["docs-quality.yml"])
        self.assertEqual(set(needs), {
            "scripts/tests/test_mutants_diff.py", "scripts/mutants_diff.py",
            "scripts/ci_fast_scope.py", "scripts/ci_select.py", ".github/workflows/mutants-diff.yml",
        })
        doc = docs["mutants-diff.yml"]
        self.assertEqual(triggers(doc), {"pull_request": {"paths": [
            "crates/sparq-core/src/**/*.rs", "crates/sparq-engine/src/**/*.rs"]}})
        self.assertEqual(doc["permissions"], {"contents": "read"})
        self.assertEqual(list(doc["jobs"]), ["core-lines"])
        job = doc["jobs"]["core-lines"]
        self.assertNotIn("strategy", job)
        self.assertIs(job["continue-on-error"], True)
        self.assertLessEqual(job["timeout-minutes"], 10)
        steps = job["steps"]
        self.assertEqual(steps[0]["with"]["fetch-depth"], 2)
        self.assertEqual(steps[1]["id"], "plan")
        self.assertEqual(steps[1]["run"], "python3 scripts/mutants_diff.py --plan")
        for step in steps[2:4]:
            self.assertEqual(step["if"], "steps.plan.outputs.eligible == 'true'")
        sweep = docs["mutants.yml"]["jobs"]["mutants-nightly-advisory"]
        install = next(s for s in sweep["steps"] if s.get("name") == "Install cargo-mutants")
        self.assertEqual(steps[2]["with"], install["with"])
        self.assertEqual(steps[3]["run"], "python3 scripts/mutants_diff.py --run")
        self.assertEqual(len(steps), 5)

    def test_only_the_allowed_workflows_start_on_a_pull_request(self):
        on_pr = {name for name, doc in documents().items()
                 if {"pull_request", "pull_request_target"} & set(triggers(doc))}
        self.assertEqual(
            sorted(on_pr - set(ALLOWED_ON_PULL_REQUEST)), [],
            "a workflow gained a pull_request trigger: run it on the push to main instead, "
            "or add it to ALLOWED_ON_PULL_REQUEST here with the reason it belongs")
        self.assertEqual(
            sorted(set(ALLOWED_ON_PULL_REQUEST) - on_pr), [],
            "listed as allowed on a pull request, but it no longer has that trigger")

    def test_no_workflow_uses_the_fork_privileged_trigger(self):
        for name, doc in documents().items():
            self.assertNotIn("pull_request_target", triggers(doc), name)

    def test_main_still_sees_every_input_a_pull_request_filter_sees(self):
        for name, doc in documents().items():
            events = triggers(doc)
            if "pull_request" not in events or name not in TABLE:
                continue
            with self.subTest(workflow=name):
                if any(entry.paths is None for entry in TABLE[name]):
                    continue  # unfiltered: main sees every change already
                self.assertLessEqual(
                    set((events["pull_request"] or {}).get("paths", ["**"])),
                    set(post_merge.suite_paths(name)),
                    f"{name}: a pull request starts it, but the same change on main does not")


class PostMergeLanes(unittest.TestCase):
    def test_no_merge_escapes_the_feature_off_check(self):
        # A newer run replaces a waiting one, so each run must check the whole tree. The script
        # holds all the logic, and test_vectorized_feature_off.py tests it; here the workflow
        # must call each leg once, unconditionally, and let its failure through.
        doc = documents()["vectorized-feature-off.yml"]
        script = "python3 scripts/check-vectorized-feature-off.py"
        self.assertEqual(doc["concurrency"], {
            "group": "vectorized-feature-off-${{ github.ref }}", "cancel-in-progress": False})
        self.assertNotIn("defaults", doc)
        self.assertEqual(sorted(doc["jobs"]), ["default-build", "quick-gates"])
        for job in doc["jobs"].values():
            self.assertEqual(sorted(job), ["concurrency", "name", "runs-on", "steps"])
            for step in job["steps"]:
                self.assertLessEqual(set(step), {"name", "uses", "with", "run", "env", "if"})
        runs = [step for step in doc["jobs"]["default-build"]["steps"] if "run" in step]
        self.assertEqual([(step["run"], step.get("if"), step.get("env")) for step in runs], [
            (f"{script} --leg2", None, None),
            ("python3 scripts/tests/test_vectorized_feature_off.py", "always()", None)])
        quick = doc["jobs"]["quick-gates"]["steps"]
        self.assertFalse([step for step in quick if "if" in step])
        for command in (f"{script} --leg1 metadata.json", f"{script} --self-test",
                        f"{script} --leg3"):
            self.assertTrue([step for step in quick if command in step.get("run", "").split("\n")],
                            command)

    def test_the_feature_off_check_runs_when_its_inputs_change(self):
        events = triggers(documents()["vectorized-feature-off.yml"])
        self.assertIsNone(events["workflow_dispatch"])
        self.assertEqual(set(post_merge.suite_paths("vectorized-feature-off.yml")), {
            "**/*.rs", "**/Cargo.toml", "Cargo.lock", "rust-toolchain*", ".cargo/**",
            "js/package.json", "crates/sparq-wasm/npm.toml",
            ".github/workflows/vectorized-feature-off.yml",
            "scripts/check-vectorized-feature-off.py",
            "scripts/tests/test_vectorized_feature_off.py"})

    def test_the_table_has_no_mistake(self):
        text = post_merge.TABLE.read_text(encoding="utf-8")
        self.assertEqual(post_merge.read_entries(text)[1], [])
        self.assertEqual(set(TABLE), set(main_health.SUITES) | BESIDES_THE_RELEASE_SUITES
                         | set(DAILY_CHECKS))
        self.assertFalse(set(DAILY_CHECKS) & (set(main_health.SUITES)
                                              | BESIDES_THE_RELEASE_SUITES))
        # ci-main answers soon; the long proofs run once a day at most.
        self.assertEqual([entry.hours for entry in TABLE["ci-main.yml"]], [1])
        for name, hours in {"zk-toolchain.yml": 24, "zk-exact-evaluator.yml": 24,
                            **DAILY_CHECKS}.items():
            self.assertEqual({entry.hours for entry in TABLE[name]}, {hours}, name)

    def test_only_a_suite_with_new_inputs_every_time_runs_without_a_change(self):
        self.assertEqual({name: entry.idle_hours for name, entries in TABLE.items()
                          for entry in entries if entry.idle_hours is not None},
                         # The fuzzing corpus is in a cache that GitHub deletes after a week.
                         dict.fromkeys(nightly_alert.MOVING, 168) | {"fuzz.yml": 144})

    def test_a_daily_check_starts_for_every_file_its_steps_name(self):
        docs = documents()
        for name in sorted(DAILY_CHECKS):
            for entry in TABLE[name]:
                with self.subTest(workflow=name):
                    named = files_named_in(docs[name]["jobs"]) | {
                        f".github/workflows/{name}", "crates/sparq-core/src/lib.rs"}
                    self.assertEqual([file for file in sorted(named)
                                      if not post_merge.matches(entry.paths, [file])], [])
                    if entry.paths is not None:
                        self.assertEqual((BUILD_SETUP | DATA_READ.get(name, set()))
                                         - set(entry.paths), set())

    def test_which_files_the_steps_of_a_job_name(self):
        job = {"steps": [{"run": "cd x && python3 ./scripts/ci_report_finding.py --log no/file"},
                         {"run": '"$GITHUB_WORKSPACE/scripts/ci-free-disk.sh" ../docs/release.md'},
                         {"with": {"path": "ci/post-merge.toml"}}]}
        self.assertEqual(files_named_in({"a": job}), {
            "ci/post-merge.toml", "docs/release.md", "scripts/ci-free-disk.sh",
            "scripts/ci_report_finding.py", "scripts/lib/bot_issues.py"})

    def test_every_path_in_the_table_exists(self):
        # A misspelled or renamed path would keep its suite from ever starting for that file.
        root = post_merge.TABLE.parents[1]
        tracked = subprocess.run(["git", "-C", str(root), "ls-files", "-z"], check=True,
                                 stdout=subprocess.PIPE, text=True).stdout.split("\0")
        self.assertEqual([(name, path) for name in TABLE for path in post_merge.suite_paths(name)
                          if not any(map(post_merge.glob(path.removeprefix("!")).match, tracked))],
                         [])

    def test_what_a_push_to_main_starts(self):
        self.assertEqual({name for name, doc in documents().items()
                          if starts_on_a_push_to_main(doc)}, set(ON_EVERY_PUSH),
                         "a suite that runs after merges belongs in ci/post-merge.toml")

    def test_every_suite_can_be_started_on_main_and_by_hand(self):
        docs = documents()
        for name in TABLE:
            with self.subTest(workflow=name):
                events = triggers(docs[name])
                self.assertIn("workflow_dispatch", events)
                self.assertNotIn(name, ON_EVERY_PUSH)
                self.assertFalse(starts_on_a_push_to_main(docs[name]))
                inputs = (events["workflow_dispatch"] or {}).get("inputs") or {}
                for key, field in inputs.items():
                    # post-merge.yml sets no input, so what it starts is the plain suite.
                    self.assertFalse(field.get("required"))
                    self.assertIn(field.get("default"), ("", False)
                                  if (name, key) not in DEFAULT_INPUTS
                                  else (DEFAULT_INPUTS[name, key],))

    def test_the_run_that_post_merge_starts_is_the_whole_check(self):
        docs = documents()
        self.assertEqual({f"{name}:{job_id}": job["if"] for name in DAILY_CHECKS
                          for job_id, job in docs[name]["jobs"].items() if "if" in job},
                         DAILY_CONDITIONS)
        # A person's dispatch of these does less, or other work.
        for name, job_id, step_id, person, started in (
                ("fuzz.yml", "fuzz", "budget", "secs=120", "secs=240"),
                ("nightly-full-sweep.yml", "config", "cfg", "mode=smoke", "mode=full")):
            [step] = [s for s in docs[name]["jobs"][job_id]["steps"] if s.get("id") == step_id]
            settings = {key: str(value) for key, value in docs[name].get("env", {}).items()}
            for actor, expected in (("someone", person), (post_merge.BOT, started)):
                with self.subTest(name, actor=actor), tempfile.TemporaryDirectory() as folder:
                    output = Path(folder, "out")
                    subprocess.run(
                        ["bash", "-euc", step["run"]], check=True, stdin=subprocess.DEVNULL,
                        stdout=subprocess.PIPE, env={**os.environ, **settings,
                                                     "GITHUB_ACTOR": actor,
                                                     "GITHUB_OUTPUT": str(output)})
                    self.assertIn(expected, output.read_text(encoding="utf-8").split())

    def test_a_person_s_run_that_can_differ_does_not_count(self):
        docs = documents()
        self.assertEqual(
            {name for name in TABLE if any(entry.own_runs_only for entry in TABLE[name])},
            {name for name in DAILY_CHECKS if (triggers(docs[name])["workflow_dispatch"] or {})
             .get("inputs") or re.search(r"github\.actor\b|GITHUB_ACTOR", str(docs[name]["jobs"]))})

    def test_no_job_waits_for_a_schedule_that_is_gone(self):
        # Such a job or step never runs, and nothing turns red. `triggering_actor` is the person
        # who re-runs the daily run, which must still do the daily work.
        for name, doc in documents().items():
            if "schedule" in triggers(doc) or name == "nightly-alerts.yml":
                continue  # nightly-alerts reads the event of the run that it reports
            text = str(doc["jobs"]).replace("event_name != 'schedule'", "")
            with self.subTest(workflow=name):
                self.assertNotRegex(text, r"\bschedule\b|\btriggering_actor\b")

    def test_only_a_workflow_that_watches_the_outside_has_a_schedule(self):
        self.assertEqual({name for name, doc in documents().items()
                          if "schedule" in triggers(doc)}, set(KEEPS_A_SCHEDULE))

    def test_a_run_going_on_main_is_never_cancelled(self):
        # One run at a time per workflow per ref, and only the newest waiting run kept. A pull
        # request's new push still supersedes the old run, so there the flag is an expression.
        docs = documents()
        for name in TABLE:
            with self.subTest(workflow=name):
                concurrency = docs[name]["concurrency"]
                self.assertIn(concurrency["cancel-in-progress"],
                              (False, "${{ github.ref != 'refs/heads/main' }}"))
                if name != "pages.yml":  # one site, whatever the branch
                    self.assertIn("github.ref", concurrency["group"])


def files_named_in(jobs: dict) -> set[str]:
    """The files of this repository that the steps of these jobs name, with the modules of
    scripts/lib that the scripts among them import."""
    tracked = set(subprocess.run(["git", "-C", str(ROOT), "ls-files", "-z"], check=True,
                                 stdout=subprocess.PIPE, text=True).stdout.split("\0"))
    text = re.sub(r"\$\{?\w+", "", str([job.get("steps") for job in jobs.values()]))
    found = {re.sub(r"^(\.{0,2}/)+", "", word)  # also `../x` and `$GITHUB_WORKSPACE/x`
             for word in re.findall(r"[\w./-]*/[\w./-]+", text)} & tracked
    waiting = [name for name in found if name.endswith(".py")]
    while waiting:
        source = (ROOT / waiting.pop()).read_text(encoding="utf-8")
        for module, names in re.findall(r"^\s*from \.?lib(?:\.(\w+))? import ([\w, ]+)", source,
                                        re.MULTILINE):
            for one in [module] if module else re.split(r"\W+", names):
                name = f"scripts/lib/{one}.py"
                if name in tracked - found:
                    found.add(name)
                    waiting.append(name)
    return found


def listed(value) -> list:
    """A trigger filter as a list: GitHub also accepts one plain string."""
    return [value] if isinstance(value, str) else list(value or [])


def starts_on_a_push_to_main(doc: dict) -> bool:
    events = triggers(doc)
    if "push" not in events:
        return False
    push = events["push"] or {}
    if "branches" in push:
        return any(fnmatch("main", pattern) for pattern in listed(push["branches"]))
    if "branches-ignore" in push:
        return not any(fnmatch("main", pattern) for pattern in listed(push["branches-ignore"]))
    return not {"tags", "tags-ignore"} & set(push)  # tags alone: no branch starts it


def started_by_a_merge(docs: dict[str, dict]) -> set[str]:
    """What a push to main starts, the suites post-merge.yml starts, and what starts when one of
    these ends."""
    started = {name for name, doc in docs.items() if starts_on_a_push_to_main(doc)} | set(TABLE)
    while True:
        ended = {docs[name].get("name") for name in started}
        more = {name for name, doc in docs.items() if ended & set(
            listed((triggers(doc).get("workflow_run") or {}).get("workflows")))} - started
        if not more:
            return started
        started |= more


def group_of(holder: dict) -> str:
    """The concurrency group of a workflow or a job, in lower case: GitHub ignores case."""
    concurrency = holder.get("concurrency") or ""
    return str(concurrency.get("group", "") if isinstance(concurrency, dict)
               else concurrency).lower()


def sharing_problems(docs: dict[str, dict]) -> list[str]:
    """Groups that two workflows could share, or that two pull requests could.

    A group belongs to the workflow whose file name it starts with, so names that start with
    different files cannot meet. The lanes are the only groups meant to be shared.
    """
    problems, stems = [], {Path(name).stem.lower() for name in docs}
    for name, doc in docs.items():
        own = Path(name).stem.lower()
        on_pr = bool({"pull_request", "pull_request_target", "merge_group"} & set(triggers(doc)))
        for where, holder in [(name, doc)] + [
                (f"{name}:{job_id}", job) for job_id, job in doc["jobs"].items()]:
            group = group_of(holder)
            if not group or names_a_lane(holder):
                continue  # lane_problems checks these to the letter
            owner = max((stem for stem in stems if group == stem or group.startswith(f"{stem}-")),
                        key=len, default=None)
            if owner != own and (owner or on_pr):
                problems.append(f"{where}: {group!r} could be shared; start it with {own}-")
            elif on_pr and not re.search(r"github\.(ref|event\.pull_request\.number)\b", group):
                problems.append(f"{where}: {group!r} is the same for every pull request")
    return problems


def lane_group(name: str, lane: str, job_id: str, matrix: bool) -> str:
    """Use the main lane, a declared pull request queue, or a group unique to the job.

    A suite of ci/post-merge.toml runs there by dispatch, any other workflow by a push. The job
    id is written out because `github.job` is empty until the job's steps run.
    """
    own = (f"format('{{0}}-{job_id}-{{1}}', github.run_id, strategy.job-index)" if matrix
           else f"format('{{0}}-{job_id}', github.run_id)")
    on_main = ("github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'"
               if name in TABLE else "github.event_name == 'push'")
    turns = pull_request_turns(name, PULL_REQUEST_LANES.get(f"{name}:{job_id}", 0))
    return f"${{{{ {on_main} && {lane} || {turns}{own} }}}}"


def pull_request_turns(name: str, lanes: int) -> str:
    """The part of a group that spreads the runs of pull requests over `lanes` groups.

    Expressions have no arithmetic, so the last digit of the run number picks the group: one
    condition for each group but the last."""
    if not lanes:
        return ""
    picks = [" || ".join(f"endsWith(github.run_number, '{digit}')"
                         for digit in range(lane, 10, lanes)) for lane in range(lanes - 1)]
    places = "-".join(f"{{{place}}}" for place in range(lanes - 1))
    return (f"github.event_name == 'pull_request' && format('{Path(name).stem}-pull-requests-"
            f"{places}', {', '.join(picks)}) || ")


def lanes_open_to(name: str) -> tuple[str, frozenset[str]]:
    """(the prefix, the names) of the groups a workflow's post-merge jobs may wait in."""
    return (CI_MAIN_SHORT, CI_MAIN_SHORTS) if name == "ci-main.yml" else (LANE, LANES)


def names_a_lane(holder: dict) -> bool:
    return any(part in group_of(holder) for part in (LANE, CI_MAIN_SHORT, "matrix.lane"))


def machines_of(job: dict, lane: str | None) -> list[tuple[str, str]]:
    """(what it runs on, its lane) for each leg; `lane` is the one all legs share, if any.

    Raises ValueError when the machines come from the matrix in a way this cannot read."""
    machine = str(job.get("runs-on"))
    if not re.search(r"\bmatrix\b", machine):
        return [(machine.lower(), str(lane))]
    axis = re.fullmatch(r"\$\{\{\s*matrix(?:\.([\w-]+)|\['([^']+)'\])\s*\}\}", machine.strip())
    matrix = (job.get("strategy") or {}).get("matrix")
    if not axis or not isinstance(matrix, dict):
        raise ValueError(f"cannot read the machines of {machine}")
    key = axis[1] or axis[2]
    values, rows = matrix.get(key, []), matrix.get("include", [])
    if not isinstance(values, list) or not isinstance(rows, list):
        raise ValueError(f"cannot read the machines of {machine}")
    return ([(str(value).lower(), str(lane)) for value in values]
            + [(str(row[key]).lower(), lane or str(row.get("lane"))) for row in rows if key in row])


def lanes_of(name: str, job_id: str, job: dict) -> tuple[set[str], list[str]]:
    """(the lanes this job's legs wait for, what is wrong with how it waits)."""
    where, (prefix, declared) = f"{name}:{job_id}", lanes_open_to(name)
    concurrency = job.get("concurrency")
    if not isinstance(concurrency, dict):
        return set(), [f"{where}: no lane"]
    problems = []
    if "uses" in job:
        problems.append(f"{where}: a called workflow holds a runner for each of its own jobs")
    if concurrency.get("queue") != "max":
        problems.append(f"{where}: without `queue: max` a waiting job cancels the one before it")
    if concurrency.get("cancel-in-progress", False) is not False:
        problems.append(f"{where}: cancel-in-progress would stop another suite's job")
    group = str(concurrency.get("group"))
    matrix = (job.get("strategy") or {}).get("matrix")
    literal = re.search(rf"'({prefix}[^']*)'", group)
    if literal:
        lanes, named = {literal[1]}, f"'{literal[1]}'"
    elif (isinstance(matrix, dict) and set(matrix) == {"include"}
          and isinstance(matrix["include"], list)):
        lanes, named = {str(row.get("lane")) for row in matrix["include"]}, "matrix.lane"
    else:
        lanes, named = set(), "'<lane>'"
    expected = lane_group(name, named, job_id, matrix is not None)
    if group != expected:
        problems.append(f"{where}: the group is {group!r}, expected {expected!r}")
    problems += [f"{where}: {lane} is not a declared lane" for lane in sorted(lanes - declared)]
    try:
        machines = machines_of(job, literal[1] if literal else None)
    except ValueError as error:
        machines = []
        problems.append(f"{where}: {error}")
    for system, lane in machines:
        if lane in LANES and (lane == MAC_LANE) != ("macos" in system):
            problems.append(f"{where}: {system} in {lane}, but {MAC_LANE} is for Mac jobs alone")
    return lanes, problems


def legs_of(job: dict) -> int:
    """How many of a job's legs may wait in a lane together. Raises ValueError when that is only
    known once the job runs and nothing limits it on main."""
    matrix = (job.get("strategy") or {}).get("matrix")
    if matrix is None:
        return 1
    if "fromJSON" in str(matrix):
        limit = re.match(r"\$\{\{ github\.ref == 'refs/heads/main' && (\d+) \|\| ",
                         str(job["strategy"].get("max-parallel")))
        if not limit:
            raise ValueError("a matrix of unknown size needs a `max-parallel` on main")
        return int(limit[1])
    # An `include` row may extend another leg, so this can only be too high.
    return (math.prod(len(values) for key, values in matrix.items()
                      if key not in ("include", "exclude")) if set(matrix) != {"include"} else 0
            ) + len(matrix.get("include") or [])


def lane_problems(docs: dict[str, dict]) -> list[str]:
    problems, exceptions, waiting = [], set(), {}
    holders: dict[str, list[str]] = {}
    merged = started_by_a_merge(docs)
    for name, doc in docs.items():
        if names_a_lane(doc):
            problems.append(f"{name}: a run that holds a lane waits for its own jobs forever")
        for job_id, job in doc["jobs"].items():
            where = f"{name}:{job_id}"
            if name not in merged or where in OUTSIDE_THE_LANES or where in NOT_STARTED_BY_A_MERGE:
                if name in merged:
                    exceptions.add(where)
                if names_a_lane(job):
                    problems.append(f"{where}: names a lane, but is listed as outside the "
                                    "lanes or not started by a merge")
                continue
            lanes, wrong = lanes_of(name, job_id, job)
            problems += wrong
            for lane in lanes:
                holders.setdefault(lane, []).append(where)
                if (lane in DAILY_LANES) != (name in DAILY_CHECKS) and lane != MAC_LANE:
                    problems.append(f"{where}: {lane}, but the daily checks and they alone wait "
                                    f"in {', '.join(sorted(DAILY_LANES))}")
                try:
                    waiting[lane] = waiting.get(lane, 0) + legs_of(job)
                except ValueError as error:
                    problems.append(f"{where}: {error}")
            if not group_of(doc):
                # One run at a time keeps each lane's queue far below the 100 GitHub allows.
                problems.append(f"{name}: no workflow-level group")
    for lane, users in holders.items():
        if ALONE_IN_A_LANE & set(users) and set(users) - ALONE_IN_A_LANE:
            problems.append(f"{lane}: {', '.join(users)} share it with a job that takes hours")
        if waiting.get(lane, 0) > QUEUE_LIMIT:
            problems.append(f"{lane}: {waiting[lane]} jobs may wait in it, over {QUEUE_LIMIT}")
    problems += [f"{lane}: no job uses it"
                 for lane in sorted((LANES | CI_MAIN_SHORTS) - set(holders))]
    stale = ALONE_IN_A_LANE - {user for users in holders.values() for user in users}
    stale |= (set(OUTSIDE_THE_LANES) | set(NOT_STARTED_BY_A_MERGE)) - exceptions
    return problems + [f"{entry}: listed as an exception, but gone" for entry in sorted(stale)]


def spread_over(job: dict, systems, lane=None, runs_on="${{ matrix.os }}", **more) -> None:
    """Run windows-store's `job`, which has a lane and no matrix, once for each of `systems`."""
    lane = lane or re.search(rf"'({LANE}[^']*)'", job["concurrency"]["group"])[1]
    job["strategy"] = {"matrix": {**({} if systems is None else {"os": systems}), **more}}
    job["runs-on"] = runs_on
    job["concurrency"]["group"] = lane_group(
        "windows-store.yml", f"'{lane}'", "store-tests", matrix=True)


class RunnerLanes(unittest.TestCase):
    """The suites a merge starts hold at most LANE_COUNT runners between them, and a Mac.

    ci-main's groups and the mutation sweep come on top."""

    def setUp(self):
        self.docs = documents()

    def test_every_post_merge_job_waits_for_a_declared_lane(self):
        self.assertEqual(lane_problems(self.docs), [])

    def test_the_mutation_sweep_has_few_runners(self):
        doc = self.docs["mutants.yml"]
        [job] = doc["jobs"].values()
        self.assertEqual(job["strategy"]["max-parallel"], MUTANT_RUNNERS)
        self.assertEqual(doc["concurrency"], {"group": "mutants-${{ github.ref }}",
                                              "cancel-in-progress": False})

    def test_no_two_workflows_or_pull_requests_share_a_group(self):
        self.assertEqual(sharing_problems(self.docs), [])

    def test_every_release_suite_is_covered(self):
        self.assertLessEqual(set(main_health.SUITES), started_by_a_merge(self.docs))

    def test_a_job_listed_as_not_started_by_a_merge_is_not(self):
        for entry, event in NOT_STARTED_BY_A_MERGE.items():
            with self.subTest(entry):
                name, job_id = entry.split(":")
                condition = self.docs[name]["jobs"][job_id]["if"]
                self.assertNotIn("||", condition)
                terms = [term.strip() for term in condition.split("&&")]
                self.assertIn(f"github.event_name == '{event}'", terms)
                if event == "workflow_dispatch":
                    # test_every_suite_can_be_started_on_main_and_by_hand: false by default.
                    inputs = triggers(self.docs[name])["workflow_dispatch"]["inputs"]
                    self.assertTrue({f"inputs.{field}" for field in inputs} & set(terms))

    def test_forge_queues_preserve_pull_request_coverage(self):
        doc = self.docs["zk-toolchain.yml"]
        paths = triggers(doc)["pull_request"]["paths"]
        for crate in ("sparq-zk-acir", "sparq-zk-query", "sparq-zk-query-wasm"):
            self.assertIn(f"crates/{crate}/**", paths)
        self.assertEqual(PULL_REQUEST_LANES["zk-toolchain.yml:forge-suite"], 3)
        self.assertEqual(doc["concurrency"], {
            "group": "zk-toolchain-${{ github.ref }}",
            "cancel-in-progress": "${{ github.ref != 'refs/heads/main' }}",
        })
        job = doc["jobs"]["forge-suite"]
        self.assertEqual(job["concurrency"]["queue"], "max")
        self.assertIs(job["concurrency"].get("cancel-in-progress", False), False)

    def test_the_runs_of_pull_requests_take_turns(self):
        def group(number: int) -> str:
            """Evaluate the part of the expression that pull requests use."""
            text = pull_request_turns("suite.yml", lanes).split(" && ", 1)[1].removesuffix(" || ")
            text = re.sub(r"endsWith\(github\.run_number, '(\d)'\)",
                          lambda digit: str(str(number).endswith(digit[1])), text)
            return eval(text.replace("||", "or"), {"format": lambda form, *a: form.format(*a)})

        for lanes in {2, 3, *PULL_REQUEST_LANES.values()}:
            groups = [group(number) for number in range(100, 120)]
            self.assertEqual(len(set(groups)), lanes)
            # Adjacent digits within one decade pick different groups. With three groups,
            # runs ending in 9 and 0 share a queue across the decade boundary.
            self.assertEqual({len(set(groups[i:i + 2])) for i in range(9)}, {2})
        self.assertEqual(pull_request_turns("suite.yml", 0), "")

    def test_each_way_to_break_a_lane_is_reported(self):
        def store(docs):
            return docs["windows-store.yml"]["jobs"]["store-tests"]

        def lint(docs):
            return docs["ci-main.yml"]["jobs"]["lint"]

        def rows(docs):
            return docs["gui.yml"]["jobs"]["tauri-build"]

        on_main = (r"github\.event_name == 'workflow_dispatch' && "
                   r"github\.ref == 'refs/heads/main' && ")

        def regroup(job, old, new):
            group = job["concurrency"]["group"]
            job["concurrency"]["group"] = re.sub(old, new, group)
            self.assertNotEqual(job["concurrency"]["group"], group)

        def spread(docs, systems, lane=None, runs_on="${{ matrix.os }}", **more):
            return spread_over(store(docs), systems, lane, runs_on, **more)

        a_lane = {"group": f"{LANE}1", "queue": "max"}
        faults = (
            ("no lane", lambda docs: store(docs).pop("concurrency")),
            ("without `queue: max`", lambda docs: store(docs)["concurrency"].pop("queue")),
            ("cancel-in-progress",
             lambda docs: store(docs)["concurrency"].update({"cancel-in-progress": True})),
            (f"{LANE}{LANE_COUNT + 1} is not a declared lane",
             lambda docs: regroup(store(docs), LANE + r"\d+", f"{LANE}{LANE_COUNT + 1}")),
            ("None is not a declared lane",
             lambda docs: rows(docs)["strategy"]["matrix"]["include"][0].pop("lane")),
            # Other events would wait in main's lanes, or legs and jobs would share a name.
            ("store-tests: the group is",
             lambda docs: regroup(store(docs), on_main, "")),
            # A dispatch on a branch would wait in main's lanes.
            ("store-tests: the group is",
             lambda docs: regroup(store(docs), r"github\.ref == 'refs/heads/main' && ", "")),
            # Nothing would hold the lane: no push starts this suite.
            ("store-tests: the group is",
             lambda docs: regroup(store(docs), on_main, "github.event_name == 'push' && ")),
            ("store-tests: the group is",
             lambda docs: regroup(store(docs), r"format\(.*\)", "github.job")),
            ("tauri-build: the group is",
             lambda docs: regroup(rows(docs), r"strategy\.job-index", "github.ref")),
            # The runs of pull requests would not take turns.
            ("forge-suite: the group is", lambda docs: regroup(
                docs["zk-toolchain.yml"]["jobs"]["forge-suite"],
                r"github\.event_name == 'pull_request' && format\(.*?'7'\)\) \|\| ", "")),
            ("waits for its own jobs", lambda docs: docs["gui.yml"].update(concurrency=a_lane)),
            ("no workflow-level group", lambda docs: docs["gui.yml"].pop("concurrency")),
            ("slsa-builder-pin-review.yml", lambda docs: docs["slsa-builder-pin-review.yml"].update({"on": {"push": None}})),
            ("slsa-builder-pin-review.yml", lambda docs: docs["slsa-builder-pin-review.yml"].update(
                {"on": {"push": {"branches": "main"}}})),
            ("slsa-builder-pin-review.yml", lambda docs: docs["slsa-builder-pin-review.yml"].update(
                {"on": {"workflow_run": {"workflows": "js"}}})),
            # Started by the end of a workflow that itself starts when a suite ends.
            ("slsa-builder-pin-review.yml", lambda docs: docs["slsa-builder-pin-review.yml"].update(
                {"on": {"workflow_run": {"workflows": ["nightly-alerts"]}}})),
            ("ci-main.yml:ninth: no lane",
             lambda docs: docs["ci-main.yml"]["jobs"].update(ninth={"steps": []})),
            ("nightly-alerts.yml:second: no lane",
             lambda docs: docs["nightly-alerts.yml"]["jobs"].update(second={"steps": []})),
            # A lane where a Mac job waits for a machine must hold up nothing else.
            (f"{MAC_LANE} is for Mac jobs alone", lambda docs: rows(docs)["strategy"][
                "matrix"]["include"][0].update(lane=f"{LANE}5")),
            (f"{MAC_LANE} is for Mac jobs alone", lambda docs: rows(docs)["strategy"][
                "matrix"]["include"][2].update(lane=MAC_LANE)),
            (f"{MAC_LANE} is for Mac jobs alone",
             lambda docs: regroup(store(docs), LANE + r"\d+", MAC_LANE)),
            (f"{MAC_LANE} is for Mac jobs alone",
             lambda docs: store(docs).update({"runs-on": "macos-15"})),
            (f"{MAC_LANE} is for Mac jobs alone",
             lambda docs: spread(docs, ["macos-15", "windows-latest"])),
            (f"{MAC_LANE} is for Mac jobs alone",
             lambda docs: spread(docs, ["macos-15"], include=[{"extra": 1}])),
            (f"{MAC_LANE} is for Mac jobs alone", lambda docs: spread(
                docs, None, include=[{"os": "macos-15"}], runs_on="${{ matrix['os'] }}")),
            (f"{MAC_LANE} is for Mac jobs alone", lambda docs: spread(
                docs, None, lane=MAC_LANE, include=[{"os": "ubuntu-latest", "label": "macos-cross"}])),
            ("cannot read the machines", lambda docs: spread(docs, ["a"], include=None)),
            ("cannot read the machines", lambda docs: spread(docs, "${{ fromJSON(inputs.os) }}")),
            ("cannot read the machines",
             lambda docs: spread(docs, ["a"], runs_on="${{ matrix.os || 'macos-15' }}")),
            ("tauri-build: the group is", lambda docs: rows(docs)["strategy"]["matrix"].update(
                include="${{ fromJSON(inputs.rows) }}")),
            ("a job that takes hours",
             lambda docs: regroup(store(docs), LANE + r"\d+", f"{LANE}2")),
            # A daily check in front of a suite, and the other way round.
            ("store-tests: post-merge-lane-4, but the daily checks", lambda docs: regroup(
                store(docs), LANE + r"\d+", f"{LANE}4")),
            ("asan: post-merge-lane-3, but the daily checks", lambda docs: regroup(
                docs["asan.yml"]["jobs"]["asan"], LANE + r"\d+", f"{LANE}3")),
            # GitHub would cancel the jobs that find a lane's queue full.
            ("a matrix of unknown size", lambda docs: docs["feature-matrix.yml"]["jobs"][
                "opt-in-features"]["strategy"].pop("max-parallel")),
            ("a matrix of unknown size", lambda docs: docs["formal-verification.yml"]["jobs"][
                "kani"]["strategy"].update({"max-parallel": "${{ inputs.n && 1 || 256 }}"})),
            ("jobs may wait in it", lambda docs: docs["differential.yml"]["jobs"]["differential"][
                "strategy"]["matrix"]["include"].extend([{}] * QUEUE_LIMIT)),
            ("ci-fast.yml:ci-fast: names a lane", lambda docs: docs["ci-fast.yml"]["jobs"][
                "ci-fast"].update(concurrency={"group": "Post-Merge-Lane-3"})),
            ("ci-fast.yml: a run that holds a lane",
             lambda docs: docs["ci-fast.yml"].update(concurrency="Post-Merge-Lane-3")),
            ("listed as outside",
             lambda docs: docs["ci-main.yml"]["jobs"]["test"].update(concurrency=a_lane)),
            # ci-main's own groups: only its jobs may use them, and its jobs use no others.
            (f"{CI_MAIN_SHORT}{CI_MAIN_SHORT_COUNT + 1} is not a declared lane",
             lambda docs: regroup(lint(docs), CI_MAIN_SHORT + r"\d+",
                                  f"{CI_MAIN_SHORT}{CI_MAIN_SHORT_COUNT + 1}")),
            ("ci-main.yml:lint: without `queue: max`",
             lambda docs: lint(docs)["concurrency"].pop("queue")),
            ("ci-main.yml:lint: the group is",
             lambda docs: regroup(lint(docs), on_main, "")),
            ("ci-main.yml:lint: the group is",
             lambda docs: regroup(lint(docs), CI_MAIN_SHORT + r"\d+", f"{LANE}1")),
            ("store-tests: the group is",
             lambda docs: regroup(store(docs), LANE + r"\d+", f"{CI_MAIN_SHORT}1")),
            ("ci-main.yml: a run that holds a lane",
             lambda docs: docs["ci-main.yml"].update(concurrency=f"{CI_MAIN_SHORT}1")),
            ("ci-fast.yml:ci-fast: names a lane", lambda docs: docs["ci-fast.yml"]["jobs"][
                "ci-fast"].update(concurrency=f"{CI_MAIN_SHORT}1")),
            (f"{CI_MAIN_SHORT}1: no job uses it", lambda docs: [
                regroup(job, f"{CI_MAIN_SHORT}1", f"{CI_MAIN_SHORT}2")
                for job in docs["ci-main.yml"]["jobs"].values()
                if f"{CI_MAIN_SHORT}1" in str(job.get("concurrency"))]),
            ("listed as an exception, but gone",
             lambda docs: docs["pages.yml"]["jobs"].pop("deploy")),
            (f"{LANE}{LANE_COUNT}: no job uses it", lambda docs: [
                regroup(job, f"{LANE}{LANE_COUNT}", f"{LANE}1")
                for doc in docs.values() for job in doc["jobs"].values()
                if f"{LANE}{LANE_COUNT}" in str(job.get("concurrency"))]
                + [row.update(lane=f"{LANE}1")
                   for job in (rows(docs), docs["nightly-full-sweep.yml"]["jobs"][
                       "tauri-smoke-other-os"])
                   for row in job["strategy"]["matrix"]["include"]]),
        )
        for message, put_in in faults:
            with self.subTest(message):
                docs = copy.deepcopy(self.docs)
                put_in(docs)
                found = lane_problems(docs)
                self.assertTrue(any(message in problem for problem in found), found)

    def test_a_mac_job_spread_over_an_axis_may_use_the_mac_lane(self):
        for systems, lane in ((["macos-15", "macos-15-intel"], MAC_LANE),
                              (["ubuntu-latest", "windows-latest"], None)):
            with self.subTest(systems):
                docs = copy.deepcopy(self.docs)
                spread_over(docs["windows-store.yml"]["jobs"]["store-tests"], systems, lane)
                self.assertEqual(lane_problems(docs), [])

    def test_each_way_to_share_a_group_is_reported(self):
        alerts = "Nightly-Alerts-${{ github.event.workflow_run.workflow_id }}"
        for name, holder, group in (
                ("ci-fast.yml", "ci-fast", alerts), ("ci-fast.yml", None, alerts),
                ("ci-fast.yml", None, "ci-fast"), ("ci-fast.yml", None, "${{ github.ref }}"),
                ("docs-quality.yml", None, "pages"), ("js.yml", "zk-query", "js-packages"),
                ("miri.yml", None, "CI-fast-${{ github.ref }}")):
            with self.subTest(name=name, holder=holder, group=group):
                docs = copy.deepcopy(self.docs)
                target = docs[name]["jobs"][holder] if holder else docs[name]
                for concurrency in (group, {"group": group, "queue": "max"}):
                    target["concurrency"] = concurrency
                    found = sharing_problems(docs)
                    self.assertEqual(len(found), 1, found)
                    self.assertIn(name, found[0])

    def test_a_workflow_file_with_the_other_suffix_is_read(self):
        with tempfile.TemporaryDirectory() as folder:
            for name in ("a.yml", "b.yaml", "c.txt"):
                Path(folder, name).write_text("on: push\n", encoding="utf-8")
            with mock.patch.object(sys.modules[__name__], "WORKFLOWS", Path(folder)):
                self.assertEqual(sorted(documents()), ["a.yml", "b.yaml"])

    def test_which_triggers_a_push_to_main_starts(self):
        for push, starts in ((None, True), ({"branches": ["main"]}, True),
                             ({"branches": ["m*"]}, True), ({"paths": ["a"]}, True),
                             ({"branches": "main"}, True), ({"branches": "next"}, False),
                             ({"branches-ignore": "main"}, False),
                             ({"branches": ["next"]}, False), ({"tags": ["v*"]}, False),
                             ({"branches-ignore": ["main"]}, False)):
            with self.subTest(push=push):
                self.assertIs(starts_on_a_push_to_main({"on": {"push": push}}), starts)


class Starter(unittest.TestCase):
    """post-merge.yml: the one workflow that may start others on main."""

    def setUp(self):
        self.doc = documents()["post-merge.yml"]

    def test_it_runs_after_each_merge_and_every_hour(self):
        events = triggers(self.doc)
        self.assertEqual(events["push"], {"branches": ["main"]})
        [cron] = events["schedule"]
        self.assertRegex(cron["cron"], r"^[1-9]\d* \* \* \* \*$")
        self.assertIs(events["workflow_dispatch"]["inputs"]["all"]["default"], False)

    def test_waiting_pushes_coalesce_without_displacing_other_requests(self):
        self.assertEqual(self.doc.get("concurrency"), {
            "group": "post-merge-${{ github.ref }}-${{ github.event_name }}-"
                     "${{ inputs.all && 'all' || 'due' }}",
            "cancel-in-progress": False})

    def test_one_queue_serializes_starts_across_events(self):
        self.assertEqual(list(self.doc["jobs"]), ["start"])
        job = self.doc["jobs"]["start"]
        self.assertEqual(job["if"], "github.ref == 'refs/heads/main'")
        self.assertEqual(job["concurrency"], {
            "group": "post-merge-start-${{ github.ref }}", "queue": "max"})

    def test_one_checkout_and_only_the_rights_the_steps_need(self):
        self.assertEqual(self.doc["permissions"], {"contents": "read"})
        job = self.doc["jobs"]["start"]
        self.assertEqual(job["permissions"], {
            "contents": "read", "actions": "write", "checks": "read",
            "issues": "write", "pull-requests": "read"})
        self.assertNotIn("needs", job)
        steps = job["steps"]
        self.assertEqual(len(steps), 5)
        checkout, start, alerts, retry, train = steps
        self.assertRegex(checkout["uses"], r"^actions/checkout@[0-9a-f]{40}$")
        self.assertEqual(checkout["with"]["ref"], "main")
        self.assertEqual(checkout["with"]["fetch-depth"], 0)
        self.assertEqual(checkout["with"]["sparse-checkout"].split(), ["ci", "scripts"])
        self.assertIs(checkout["with"]["persist-credentials"], False)
        token = {"GH_TOKEN": "${{ github.token }}"}
        self.assertEqual(start["env"], {**token, "ALL": "${{ inputs.all && 'yes' || '' }}"})
        self.assertEqual(alerts["env"], token)
        self.assertEqual(retry["env"], token)
        self.assertEqual(train["env"], token)

    def test_a_failure_does_not_skip_later_steps_or_turn_the_job_green(self):
        job = self.doc["jobs"]["start"]
        steps = job["steps"][1:]
        self.assertEqual([s["run"] for s in steps], [
            "python3 scripts/post_merge_batch.py ${ALL:+--all}",
            "python3 scripts/nightly_alert.py --catch-up",
            "python3 scripts/retry_unstarted.py",
            "python3 scripts/release_clock.py",
        ])
        # The default success() would skip these steps after a failed start.
        self.assertEqual([s.get("if") for s in steps],
                         [None] + ["${{ !cancelled() }}"] * 3)
        for holder in [job, *job["steps"]]:
            self.assertNotIn("continue-on-error", holder)
        # Each shell must pass the script's failure through to the runner.
        for step in steps:
            with self.subTest(step=step["name"]):
                result = subprocess.run(["bash", "-ec", "python3() { return 17; }\n" + step["run"]])
                self.assertEqual(result.returncode, 17)


class OneSideJob(unittest.TestCase):
    """docs-quality is the one job beside ci-fast, and only what a change cannot affect waits."""

    #: These read the tree, so no change may leave them out.
    ALWAYS = (
        "bash scripts/check-privacy-claims.sh", "python3 scripts/check-terminology.py",
        "python3 scripts/check-no-perf-numbers.py --enforce",
        "python3 scripts/check-readme-template.py --enforce",
        "python3 scripts/check-skill-frontmatter.py",
        "python3 scripts/check-raw-commitment-signers.py",
        "python3 scripts/check-no-dyn-dispatch.py",
        "python3 scripts/check-advisory-registry.py",
        "python3 bench/zk-compose/scripts/constraint_pack.py --check",
        "python3 site/scripts/gen-vcq-requirements.py --check",
        "python3 site/scripts/check-vcq-methods.py",
        "python3 scripts/tests/test_side_checks.py",
    )
    #: A step outside the list may wait for one of these and nothing else.
    CONDITIONS = {
        "steps.scope.outputs.docs != 'false'", "steps.scope.outputs.workflows != 'false'",
        "${{ !cancelled() && steps.scope.outputs.workflows != 'false' }}",
        "steps.scope.outputs.tools != 'false'",
        "${{ !cancelled() && steps.scope.outputs.docs != 'false' }}",
        "${{ !cancelled() && github.event_name == 'pull_request' }}",
        # The checks of the Rust dependencies. On main, supply-chain.yml runs them.
        "${{ !cancelled() && github.event_name != 'workflow_dispatch' && "
        "steps.scope.outputs.dependencies != 'false' }}",
        # The refresh of the merge. test_ci_fast_scope.py holds the step to that of ci-fast.yml.
        "github.event_name == 'pull_request' && github.run_attempt > 1",
    }

    def setUp(self):
        self.doc = documents()["docs-quality.yml"]
        self.steps = self.doc["jobs"]["quick-gates"]["steps"]

    def test_it_is_one_job(self):
        self.assertEqual(list(self.doc["jobs"]), ["quick-gates"])
        self.assertNotIn("paths", triggers(self.doc)["pull_request"])

    def test_the_gates_over_the_tree_run_on_every_change(self):
        for command in self.ALWAYS:
            with self.subTest(command=command):
                self.assertIsNone(_side_checks.needs_of(command, self.doc))

    def test_what_is_left_to_ci_fast_on_a_pull_request_is_what_ci_fast_runs(self):
        left = {c.line for c in _side_checks.commands(self.doc) if c.in_ci_fast}
        [step] = [s for s in documents()["ci-fast.yml"]["jobs"]["ci-fast"]["steps"]
                  if s.get("name") == "The recorded counts match their sources"]
        self.assertEqual(set(step), {"name", "run"}, "the step can be skipped")
        # test_ci_new_failure.py runs that step and holds it to this list.
        self.assertEqual(left, {f"python3 {c}" for c in COMMANDS[COUNTS]})
        self.assertGreater(len(left), 1)

    def test_every_condition_runs_its_step_when_the_scope_says_nothing(self):
        # `!= 'false'`: an output that is missing leaves nothing out.
        self.assertLessEqual({s["if"] for s in self.steps if "if" in s}, self.CONDITIONS)
        # A red list hides nothing that comes after it.
        [listed] = [i for i, s in enumerate(self.steps) if s.get("shell") == _side_checks.SHELL]
        for step in self.steps[listed + 1:]:
            self.assertTrue(step["if"].startswith("${{ !cancelled() && "), step["name"])
        [scope] = [s for s in self.steps if s.get("id") == "scope"]
        self.assertEqual(scope["run"], "python3 scripts/side_checks.py plan")
        self.assertLessEqual({"if", "continue-on-error"} & set(scope), set())
        self.assertGreaterEqual(self.steps[0]["with"]["fetch-depth"], 2)

    def test_only_the_steps_named_advisory_may_fail_quietly(self):
        quiet = [s["name"] for s in self.steps if "continue-on-error" in s]
        self.assertEqual(quiet, [s.get("name") for s in self.steps][-len(quiet):])
        for step in self.steps:
            with self.subTest(step=step.get("name")):
                self.assertEqual("(advisory)" in step.get("name", ""), "continue-on-error" in step)


if __name__ == "__main__":
    unittest.main()
