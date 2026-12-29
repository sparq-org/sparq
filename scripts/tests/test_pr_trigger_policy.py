#!/usr/bin/env python3
"""Which workflows may run on a pull request, and what the rest must do instead.

A pull request should merge in about a minute. The org has a fixed pool of runners, and the
ONE required check is `ci-fast`: every other workflow is informational, so running it before
the merge buys queue time, not a gate. The heavy informational lanes therefore run on the
push to main, and this file is the policy that stops that queue growing back unnoticed:

  * ALLOWED_ON_PULL_REQUEST is the complete list, each entry with the reason it earned a
    place. Adding a `pull_request:` trigger to any other workflow fails here.
  * MOVED_TO_MAIN is what left, and each entry must keep a `push` leg on main, a
    `workflow_dispatch` handle so an author can still run it on a branch before merging, and
    a concurrency group that never cancels a run already going on main.
  * A workflow with BOTH legs must list, under `push`, every path its `pull_request` leg
    lists — otherwise narrowing the pull-request filter would also narrow what main sees.

Run: python3 scripts/tests/test_pr_trigger_policy.py
"""
from __future__ import annotations

from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts"), str(ROOT / "scripts" / "tests")]
import main_health  # noqa: E402
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()
WORKFLOWS = ROOT / ".github" / "workflows"

# Every workflow that may start on a pull request, and why.
ALLOWED_ON_PULL_REQUEST = {
    "ci-fast.yml": "the one required check; docs/branch-protection.md",
    "docs-quality.yml": "markdown + checker gates, seconds of grep",
    "actionlint.yml": "lints the workflow files a pull request edits",
    "pr-title.yml": "reads the title only",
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
    "lws-container.yml": "its registry steps are keyed to `github.event_name != "
                         "'pull_request'`, so a push leg would publish `:latest` on every "
                         "main push; moving it needs that rework first",
}

# Every workflow this policy moved off pull requests and onto main.
MOVED_TO_MAIN = (
    # The required check's own suite after the merge: the per-job layout, the storage
    # backings and the slow list. ci-fast.yml keeps the pull-request and merge-queue legs
    # and is ONE job, so neither file can produce a skippable `ci-fast` check-run.
    "ci-main.yml",
    "gui.yml", "python.yml", "site-e2e.yml",
    "site-e2e-hero.yml", "site-visual.yml", "windows-store.yml", "lws-conformance.yml",
    "vectors-aarch64.yml", "xpath-differential.yml", "notation3tests.yml", "docs.yml",
    "sparql-crdt-lean.yml", "zk-sparql-lean.yml", "vc-api-interop.yml",
    "zk-native-composition.yml", "deploy-lint.yml", "deploy-terraform-lint.yml",
)


def triggers(doc: dict) -> dict:
    on = doc.get("on", doc.get(True))  # PyYAML reads the key `on` as True.
    return on if isinstance(on, dict) else dict.fromkeys(
        [on] if isinstance(on, str) else on or [])


def documents() -> dict[str, dict]:
    return {path.name: yaml.safe_load(path.read_text(encoding="utf-8"))
            for path in sorted(WORKFLOWS.glob("*.yml"))}


class PullRequestQueue(unittest.TestCase):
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
            if "pull_request" not in events or "push" not in events:
                continue
            with self.subTest(workflow=name):
                pr, push = events["pull_request"] or {}, events["push"] or {}
                if "paths" not in push:
                    continue  # unfiltered: main sees every change already
                self.assertLessEqual(
                    set(pr.get("paths", [])), set(push["paths"]),
                    f"{name}: narrowing the pull_request filter also narrowed main's")


class PostMergeLanes(unittest.TestCase):
    def test_every_moved_lane_still_runs_on_main_and_by_hand(self):
        docs = documents()
        for name in MOVED_TO_MAIN:
            with self.subTest(workflow=name):
                events = triggers(docs[name])
                self.assertNotIn("pull_request", events)
                self.assertEqual((events["push"] or {}).get("branches"), ["main"])
                self.assertIn("workflow_dispatch", events,
                              "an author must be able to run this on a branch before merging")

    def test_a_burst_of_merges_collapses_without_killing_a_running_suite(self):
        # One run at a time per workflow per ref, only the newest waiting run kept, and never
        # cancel the run already going on main.
        docs = documents()
        for name in MOVED_TO_MAIN:
            with self.subTest(workflow=name):
                concurrency = docs[name]["concurrency"]
                self.assertEqual(concurrency["group"],
                                 f"{name.removesuffix('.yml')}-${{{{ github.ref }}}}")
                self.assertIs(concurrency["cancel-in-progress"], False)

    def test_the_lanes_kept_on_both_legs_do_not_cancel_a_run_on_main(self):
        # These still run on pull requests, where a new push SHOULD supersede the old run, so
        # the flag is an expression rather than a constant.
        docs = documents()
        for name in ("zk-toolchain.yml", "zk-exact-evaluator.yml", "js.yml",
                     "proof-methods.yml"):
            with self.subTest(workflow=name):
                concurrency = docs[name]["concurrency"]
                self.assertEqual(concurrency["cancel-in-progress"],
                                 "${{ github.ref != 'refs/heads/main' }}")
                self.assertEqual(concurrency["group"],
                                 f"{name.removesuffix('.yml')}-${{{{ github.ref }}}}")

    def test_the_release_gate_watches_the_lanes_that_moved(self):
        # scripts/main_health.py's SUITES is what a release tag is checked against; it must
        # not name a lane that no longer runs post-merge, nor drift from this policy.
        both_legs = {"zk-toolchain.yml", "zk-exact-evaluator.yml", "js.yml",
                     "proof-methods.yml"}
        extra = set(main_health.SUITES) - set(MOVED_TO_MAIN) - both_legs
        self.assertEqual(sorted(extra), [])
        # The advisory lanes are deliberately out: their findings are swallowed by design.
        self.assertEqual(sorted(set(MOVED_TO_MAIN) - set(main_health.SUITES)),
                         ["deploy-lint.yml", "deploy-terraform-lint.yml"])


class DocsQualityCostFilter(unittest.TestCase):
    """docs-quality still runs on every pull request; its slowest suites are input-gated."""

    CONDITION = "github.event_name != 'pull_request' || steps.changes.outputs.zk_gate == 'true'"
    GATED = (
        "python3 scripts/check-zk-toolchain-gate.py --self-test",
        "python3 scripts/tests/test_zk_toolchain_gate.py",
        "python3 scripts/tests/test_zk_query_package_ci.py",
    )

    def setUp(self):
        self.job = documents()["docs-quality.yml"]["jobs"]["quick-gates"]

    def test_the_filter_itself_runs_only_on_a_pull_request(self):
        # So its outputs are empty elsewhere and the disjunct above lets every suite run.
        filters = [s for s in self.job["steps"] if "dorny/paths-filter" in str(s.get("uses"))]
        self.assertEqual(len(filters), 1)
        self.assertEqual(filters[0]["if"], "github.event_name == 'pull_request'")
        self.assertEqual(filters[0]["id"], "changes")
        # The SHA pin keeps its version comment, which PyYAML strips: read the raw text.
        raw = (WORKFLOWS / "docs-quality.yml").read_text(encoding="utf-8")
        self.assertIn(f"uses: {filters[0]['uses']} # v", raw)
        self.assertRegex(filters[0]["uses"], r"^dorny/paths-filter@[0-9a-f]{40}$")

    def test_each_gated_suite_still_runs_on_main_and_on_its_own_inputs(self):
        runs = {str(s.get("run", "")).strip(): s for s in self.job["steps"]}
        for command in self.GATED:
            with self.subTest(command=command):
                self.assertIn(command, runs, "the suite left docs-quality entirely")
                self.assertEqual(runs[command]["if"], self.CONDITION)
                self.assertNotIn("continue-on-error", runs[command])
        self.assertNotIn("continue-on-error", self.job)

    def test_the_gates_themselves_are_never_input_gated(self):
        # Only checker SELF-TESTS may be narrowed. These run on every pull request.
        always = ("bash scripts/check-privacy-claims.sh", "python3 scripts/check-terminology.py",
                  "python3 scripts/check-no-perf-numbers.py --enforce",
                  "python3 scripts/check-readme-template.py --enforce",
                  "python3 scripts/check-skill-frontmatter.py")
        runs = {str(s.get("run", "")).strip(): s for s in self.job["steps"]}
        for command in always:
            with self.subTest(command=command):
                self.assertIn(command, runs)
                self.assertNotIn("if", runs[command])

    def test_the_lane_still_starts_on_every_pull_request(self):
        events = triggers(documents()["docs-quality.yml"])
        self.assertIn("pull_request", events)
        self.assertNotIn("paths", events["pull_request"] or {})


if __name__ == "__main__":
    unittest.main()
