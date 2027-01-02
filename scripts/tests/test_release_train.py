"""Release decisions and adapters. The actual forge and registry runners are poisoned."""

import io
import json
import os
import subprocess
import sys
import unittest
from contextlib import ExitStack, redirect_stderr, redirect_stdout
from dataclasses import replace
from datetime import datetime, timedelta, timezone
from pathlib import Path
from unittest import mock

sys.path[:0] = [str(Path(__file__).resolve().parents[1]), str(Path(__file__).resolve().parent)]
import release_train as train
from _release_fixture import NEXT_PIN, PIN, Repository
from release_train import (
    Pull,
    Settings,
    State,
    branch,
    decide,
    github,
    prepare,
)


def poison(*_args, **_kwargs):
    raise AssertionError("release test reached a real network runner")


# Local Git is intentional. All forge reads, writes, git transports and
# registry reads must be supplied by the test exercising that boundary.
original_push = branch.push
blocked = ExitStack()
for owner, name in (
    (github.bot_issues, "gh"),
    (train.main_health, "gh"),
    (branch, "push"),
    (train.guard, "_http_get_json"),
):
    blocked.enter_context(mock.patch.object(owner, name, poison))


def tearDownModule():
    blocked.close()


# Saturday, deliberately. A weekday filter or a seven-day window would miss this release.
NOW = datetime(2024, 3, 2, 3, 30, tzinfo=timezone.utc)
HOUR = timedelta(hours=1)
MAIN, HEAD, OLD, TAG = "a" * 40, "b" * 40, "c" * 40, "d" * 40
VETO = github.Review("jeswr", "CHANGES_REQUESTED", NOW - HOUR, 51)
PR = Pull(
    28,
    HEAD,
    "0.4.9",
    NOW - HOUR,
    "sparq-orchestrator[bot]",
    True,
    True,
    True,
    False,
    (),
    ((HEAD, "0.4.9"),),
)
DUE = State(
    NOW, "0.4.8", Settings(), NOW - 24 * HOUR, target="0.4.9", pr=PR, health="passed", interval_ok=True
)
HELD = replace(DUE, pr=replace(PR, reviews=(VETO,)))


def pull_json():
    return {
        "number": 28,
        "state": "open",
        "draft": False,
        "mergeable": True,
        "title": "chore(release): prepare v0.4.9",
        "body": "",
        "labels": [],
        "base": {"ref": "main", "repo": {"full_name": "sparq-org/sparq"}},
        "head": {"ref": "release-plz-main", "sha": HEAD, "repo": {"full_name": "sparq-org/sparq"}},
        "user": {"login": "sparq-orchestrator[bot]", "type": "Bot"},
    }


class Decisions(unittest.TestCase):
    def test_poisoned(self):
        for runner in (github.bot_issues.gh, train.main_health.gh, train.guard._http_get_json, branch.push):
            with self.assertRaisesRegex(AssertionError, "network"):
                runner()

    def test_missing_and_empty(self):
        self.assertEqual(decide(replace(DUE, target=None)).action, "NOTHING")
        self.assertEqual(decide(replace(DUE, pr=None)).action, "REFRESH")
        self.assertEqual(decide(replace(DUE, pr=None, settings=Settings("paused"))).action, "PAUSED")
        refusal = decide(replace(DUE, foreign="unowned commit"))
        self.assertEqual((refusal.action, refusal.issue), ("WAIT_PENDING", "unowned commit"))

    def test_daily_interval_on_every_day_exact_boundary_even_with_now(self):
        for offset in range(7):
            now = NOW + offset * 24 * HOUR
            due = replace(DUE, now=now, last_tag_at=now - 24 * HOUR)
            self.assertEqual(decide(due).action, "MERGE")
            for immediate in (True, False):
                early = replace(due, now=now - timedelta(seconds=1), immediate=immediate)
                self.assertEqual(decide(early).action, "NOTHING")
                self.assertFalse(decide(early).landing)
        self.assertEqual(decide(replace(DUE, last_tag_at=None)).action, "NOTHING")

    def test_a_version_pr_opens_only_when_a_release_is_due_and_main_is_green(self):
        missing = replace(DUE, pr=None)
        late = replace(missing, last_tag_at=NOW - 30 * HOUR)
        for state, action in (
            (missing, "REFRESH"),
            (late, "REFRESH"),
            (replace(missing, health="running"), "NOTHING"),
            (replace(late, health="running"), "REFRESH"),  # busy, but each suite passed before
            (replace(late, health="unknown"), "NOTHING"),
            (replace(late, health="red"), "NOTHING"),
            (replace(missing, last_tag_at=NOW - 23 * HOUR), "NOTHING"),
            (replace(missing, last_tag_at=None), "NOTHING"),
            (replace(missing, last_tag_at=NOW - HOUR, immediate=True), "REFRESH"),  # a person asked
        ):
            d = decide(state)
            self.assertEqual((d.action, d.landing), (action, False), d)

    def test_an_attempt_goes_on_while_suites_run_again(self):
        busy = replace(DUE, health="running")
        self.assertEqual(decide(busy).action, "MERGE")
        stale = decide(replace(busy, pr=replace(PR, current=False)))
        self.assertEqual((stale.action, stale.landing), ("REFRESH", True))
        old = replace(PR, generated_at=NOW - 6 * HOUR, labelled=True)
        for pr in (old, replace(old, current=False)):
            d = decide(replace(busy, pr=pr))
            self.assertEqual((d.action, d.landing), ("NOTHING", False))

    def test_a_failed_check_frees_the_queue_and_is_reported(self):
        failed = replace(PR, checks_passed=False, checks_failed=True, labelled=True)
        d = decide(replace(DUE, pr=failed))
        self.assertEqual((d.action, d.landing), ("NOTHING", False))
        self.assertIn("ci-fast failed on the version PR #28", d.issue)
        # Once main has the fix, the PR is stale and the train refreshes it.
        self.assertEqual(decide(replace(DUE, pr=replace(failed, current=False))).action, "REFRESH")

    def test_due_stale_refresh(self):
        stale = replace(PR, current=False)
        early = replace(DUE, pr=stale, last_tag_at=NOW - HOUR)
        self.assertEqual(decide(early).action, "NOTHING")
        for state in (
            replace(early, immediate=True),
            replace(DUE, target="0.5.0"),
            replace(HELD, pr=replace(HELD.pr, current=False), immediate=True),
            replace(DUE, pr=stale, immediate=True, settings=Settings("paused")),
        ):
            d = decide(state)
            self.assertEqual((d.action, d.landing), ("REFRESH", False))
        self.assertEqual(decide(replace(early, pr=replace(stale, generated_at=NOW - 24 * HOUR))).action, "NOTHING")
        d = decide(replace(DUE, pr=stale))
        self.assertEqual((d.action, d.landing), ("REFRESH", True))

    def test_red_main_never_holds_the_merge_queue(self):
        stale = replace(PR, current=False)
        for pr in (PR, stale, replace(PR, labelled=True), replace(stale, generated_at=NOW - 24 * HOUR)):
            for health in ("red", "unknown"):
                d = decide(replace(DUE, pr=pr, health=health))
                self.assertEqual((d.action, d.landing), ("NOTHING", False))

    def test_merge_without_review_requires_verified_app_head_and_readable_reviews(self):
        self.assertEqual(PR.reviews, ())
        self.assertEqual(decide(DUE).action, "MERGE")
        for pr in (
            replace(PR, author="other"),
            replace(PR, author="Jeswr"),
            replace(PR, history=()),
            replace(PR, history=((OLD, "0.4.9"),)),
            replace(PR, history=((HEAD, "0.5.0"),)),
            replace(PR, reviews=None),
        ):
            d = decide(replace(DUE, pr=pr))
            self.assertEqual((d.action, d.landing), ("NOTHING", False))

    def test_pause_and_unknown_settings_never_land(self):
        self.assertEqual(decide(replace(DUE, settings=None)).action, "PAUSED")
        for value in ("paused", "Paused", "ON", "off", "false", "on ", "pausd"):
            result = decide(replace(DUE, settings=Settings(value)))
            self.assertEqual(result.action, "PAUSED")
            self.assertFalse(result.landing)
            self.assertIn("holds the scheduled release", result.reason)
        for values in ({}, {"RELEASE_TRAIN": ""}, {"RELEASE_TRAIN": "on"}):
            self.assertEqual(decide(replace(DUE, settings=Settings.read(values))).action, "MERGE")
        for key in ("RELEASE_TRAIN", "RELEASE_MAINTAINER"):
            with self.assertRaises(TypeError):
                Settings.read({key: None})
        with self.assertRaises(ValueError):
            Settings.read({"RELEASE_MAINTAINER": "a\nb"})

    def test_only_the_configured_maintainer_can_veto_or_lift_the_hold(self):
        other = replace(VETO, login="someone", id=52)
        approval = replace(VETO, state="APPROVED", id=53)
        for reviews in (
            (VETO,),
            (VETO, replace(approval, login="someone")),
            (replace(approval, submitted=NOW - 2 * HOUR), VETO),
            (replace(approval, id=50), VETO),
            (VETO, replace(approval, state="COMMENTED")),
            (VETO, replace(approval, state="DISMISSED")),
        ):
            result = decide(replace(DUE, pr=replace(PR, reviews=reviews)))
            self.assertEqual((result.action, result.landing), ("NOTHING", False))
            self.assertIn("requested changes", result.reason)
        for reviews in ((other,), (approval, VETO), (replace(VETO, state="DISMISSED"),)):
            self.assertEqual(decide(replace(DUE, pr=replace(PR, reviews=reviews))).action, "MERGE")
        config = Settings.read({"RELEASE_MAINTAINER": "Someone"})
        self.assertEqual(decide(replace(HELD, settings=config)).action, "MERGE")
        held = replace(DUE, settings=config, pr=replace(PR, reviews=(other,)))
        self.assertFalse(decide(held).landing)
        self.assertEqual(decide(held).action, "NOTHING")

    def test_all_safety_conditions_and_label_while_waiting(self):
        self.assertEqual(decide(DUE).action, "MERGE")
        self.assertEqual(decide(replace(DUE, health="unknown")).action, "NOTHING")
        for state in (
            replace(DUE, interval_ok=False),
            replace(DUE, pr=replace(PR, checks_passed=False)),
            replace(DUE, pr=replace(PR, mergeable=False)),
        ):
            for labelled in (False, True):  # waiting starts no hold, and keeps one
                d = decide(replace(state, pr=replace(state.pr, labelled=labelled)))
                self.assertEqual((d.action, d.landing), ("NOTHING", labelled))

    def test_pending_takes_priority_and_only_retries_for_passed_suites(self):
        pending = replace(DUE, pending_at=NOW - HOUR, details="Waiting for CI", health="unknown")
        d = decide(pending)
        self.assertEqual((d.action, d.issue, d.retry_tag), ("WAIT_PENDING", "", False))
        self.assertIn("Waiting for CI", d.reason)
        for state in (replace(pending, health="red"), replace(pending, pending_at=NOW - 24 * HOUR)):
            d = decide(state)
            self.assertTrue(d.issue)
            self.assertFalse(d.retry_tag)
        self.assertTrue(decide(replace(pending, health="passed")).retry_tag)
        self.assertFalse(decide(replace(pending, health="passed", tagging=True)).retry_tag)
        d = decide(replace(DUE, failed_run="publish.yml failed"))
        self.assertEqual((d.action, d.issue, d.retry_tag), ("WAIT_PENDING", "publish.yml failed", False))


    def test_look_again_soon_only_while_a_release_is_on_its_way(self):
        def again(state):
            return train.again(state, decide(state))

        old = train.FOLLOW
        pending = replace(DUE, pending_at=NOW - HOUR, health="unknown")
        for state in (
            DUE,
            replace(DUE, pr=None),
            replace(DUE, health="unknown"),
            replace(DUE, pr=None, health="running"),
            replace(DUE, pr=replace(PR, checks_passed=False)),
            replace(DUE, pr=replace(PR, current=False)),
            replace(DUE, target="0.5.0"),
            pending,
            replace(pending, health="red"),  # post-merge.yml can still repeat a job without a runner
        ):
            self.assertTrue(again(state), decide(state))
        for state in (
            HELD,
            replace(DUE, target=None),
            replace(DUE, settings=None),
            replace(DUE, settings=Settings("paused")),
            replace(DUE, pr=None, settings=Settings("paused")),
            replace(DUE, health="red"),
            replace(DUE, foreign="unowned commit"),
            replace(DUE, failed_run="publish.yml failed"),
            replace(DUE, last_tag_at=NOW - HOUR),
            replace(DUE, pr=None, last_tag_at=NOW - HOUR),
            replace(DUE, pr=replace(PR, checks_passed=False, checks_failed=True)),
            replace(
                DUE,
                last_tag_at=NOW - 24 * HOUR - old,
                pr=replace(PR, checks_passed=False, generated_at=NOW - old),
            ),
            replace(DUE, pr=None, health="unknown", last_tag_at=NOW - 24 * HOUR - old),
            replace(pending, pending_at=NOW - old),
        ):
            self.assertFalse(again(state), decide(state))


class Actions(unittest.TestCase):
    def setUp(self):
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.stack.enter_context(
            mock.patch.dict(
                os.environ,
                {
                    "GITHUB_REPOSITORY": "sparq-org/sparq",
                    "GH_TOKEN": "read-only",
                    "TRAIN_TOKEN": "installation",
                },
            )
        )
        for name, result in (
            ("pull", pull_json()),
            ("reviews", ()),
            ("ci_fast", True),
            ("ref", MAIN),
            ("merge", None),
            ("landing", None),
            ("report", None),
            ("retry_tag", None),
        ):
            setattr(
                self, name, self.stack.enter_context(mock.patch.object(github, name, return_value=result))
            )
        self.enabled = self.stack.enter_context(mock.patch.object(train, "enabled", return_value=True))
        self.tag = self.stack.enter_context(
            mock.patch.object(train, "tag_exists", side_effect=lambda _repo, version: version == "0.4.8")
        )

    def act(self, state=DUE):
        train.act(Path("."), MAIN, state, decide(state))

    def test_app_is_used_for_label_and_merge_and_token_is_restored(self):
        tokens = []
        self.merge.side_effect = lambda _: tokens.append(os.environ["GH_TOKEN"])
        self.landing.side_effect = lambda *_: tokens.append(os.environ["GH_TOKEN"])
        self.act()
        self.assertEqual(tokens, ["installation", "installation"])
        self.assertEqual(os.environ["GH_TOKEN"], "read-only")
        self.merge.assert_called_once_with(PR)
        self.landing.assert_called_once_with(28, True)

    def test_label_leaves_on_veto_pause_or_early_tick_and_arrives_during_refresh(self):
        for state in (HELD, replace(DUE, settings=Settings("paused")), replace(DUE, last_tag_at=NOW - HOUR)):
            self.reviews.return_value = state.pr.reviews
            self.act(replace(state, pr=replace(state.pr, labelled=True)))
            self.landing.assert_called_once_with(28, False)
            self.landing.reset_mock()
        with mock.patch.object(train, "workspace_version", return_value="0.4.8"):
            self.act(replace(DUE, pr=replace(PR, current=False)))
        self.landing.assert_called_once_with(28, True)
        self.merge.assert_not_called()

    def test_veto_before_label_or_immediately_before_merge(self):
        self.reviews.return_value = (VETO,)
        with self.assertRaisesRegex(train.Held, "requested changes"):
            self.act()
        self.landing.assert_not_called()
        self.reviews.side_effect = [(), (VETO,)]
        with self.assertRaisesRegex(train.Held, "requested changes"):
            self.act()
        self.assertEqual(self.landing.call_args_list, [mock.call(28, True), mock.call(28, False)])
        self.merge.assert_not_called()

    def test_unreadable_reviews_stop_writes_and_other_reviewers_do_not(self):
        self.reviews.side_effect = OSError("reviews unavailable")
        for labelled in (True, False):
            with self.assertRaises(OSError):
                self.act(replace(DUE, pr=replace(PR, labelled=labelled)))
        self.landing.assert_not_called()
        self.merge.assert_not_called()
        self.reviews.side_effect = [(), (replace(VETO, login="other"),)]
        self.act()
        self.merge.assert_called_once_with(PR)

    def test_pause_between_label_and_merge_and_failures_stop_the_write(self):
        self.enabled.side_effect = [True, False]
        with self.assertRaisesRegex(ValueError, "release settings changed"):
            self.act()
        self.merge.assert_not_called()
        self.enabled.side_effect = OSError("unreadable")
        with self.assertRaises(OSError):
            self.act()
        self.merge.assert_not_called()

    def test_freshness_races_stop_writes(self):
        for runner, answer in (
            (self.reviews, None),
            (self.ci_fast, False),
            (self.pull, pull_json() | {"mergeable": False}),
            (self.pull, pull_json() | {"title": "foreign"}),
            (self.enabled, False),
        ):
            with self.subTest(runner=runner):
                old = runner.return_value
                try:
                    runner.return_value = answer
                    with self.assertRaises(ValueError):
                        self.act()
                finally:
                    runner.return_value = old
        for present in (False, True):
            self.tag.side_effect = None
            self.tag.return_value = present
            with self.assertRaises(ValueError):
                self.act()
        self.merge.assert_not_called()
        self.landing.assert_not_called()

    def test_no_op_and_unauthorized_merge(self):
        self.act(HELD)
        self.act(replace(DUE, target=None, pr=None))
        self.report.assert_not_called()
        self.landing.assert_not_called()
        with self.assertRaisesRegex(ValueError, "does not authorize"):
            train.act(Path("."), MAIN, HELD, decide(DUE))

    def test_retry_idempotence_and_alert(self):
        pending = replace(DUE, pr=None, pending_at=NOW - 25 * HOUR)
        self.act(pending)
        self.retry_tag.assert_not_called()  # the tag has appeared
        self.report.assert_called_once()
        self.tag.side_effect = None
        self.tag.return_value = False
        self.act(pending)
        self.retry_tag.assert_called_once()

    def test_queue_moves_until_label_then_refresh_and_land_inside_hold(self):
        """Five-minute merges, three lost observations and a half-hour guest build."""
        env = {
            "GITHUB_REPOSITORY": "sparq-org/sparq",
            "GITHUB_EVENT_NAME": "schedule",
            "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": OLD,
            "OVERRIDE": "",
            "IMMEDIATE": "false",
            "DRY_RUN": "false",
            "GITHUB_STEP_SUMMARY": os.devnull,
        }
        checkout = main = MAIN
        state = replace(DUE, pr=replace(PR, current=False))
        time = NOW
        outputs = {}

        def advance(minutes=5):
            nonlocal main, time
            time += timedelta(minutes=minutes)
            if not state.pr.labelled:
                main = f"{int(main, 16) + minutes // 5:040x}"

        def snapshot(*_, **kwargs):
            advance()
            return state, state.pr.head

        def restart(repo, attempt):
            nonlocal checkout
            self.assertLessEqual(attempt, 3)
            advance()
            checkout = main
            train.run("decide", env | {"DECISION_ATTEMPT": str(attempt)}, repo)

        def step():
            nonlocal checkout
            advance()
            checkout = main
            train.run("decide", env, Path("."))
            advance()
            if outputs["act"] == "true":
                train.run(
                    "merge",
                    env
                    | {
                        "EXPECTED": outputs["action"],
                        "BASE": outputs["base"],
                        "VERSION": outputs["version"],
                        "PREVIOUS": outputs["previous"],
                    },
                    Path("."),
                )
            return outputs["action"]

        def label(number, enable):
            nonlocal state
            self.assertEqual((number, enable), (28, True))
            state = replace(state, pr=replace(state.pr, labelled=True))

        self.ref.side_effect = lambda _: main
        self.landing.side_effect = label
        with (
            mock.patch.object(prepare, "git", side_effect=lambda *_: checkout),
            mock.patch.object(train, "output", side_effect=outputs.update),
            mock.patch.object(train, "observe", side_effect=snapshot),
            mock.patch.object(train, "read_commit"),
            mock.patch.object(train, "workspace_version", return_value="0.4.8"),
            mock.patch.object(train, "restart", side_effect=restart) as retries,
            mock.patch.object(branch, "ancestor", return_value=True),
            mock.patch.object(github, "check_app"),
            redirect_stdout(io.StringIO()),
        ):
            self.assertEqual(step(), "WAIT")
            self.assertEqual(retries.call_count, 2)
            self.assertNotEqual(outputs["base"], main)
            self.landing.assert_called_once_with(28, True)
            self.merge.assert_not_called()
            start = time
            advance(60)
            self.assertEqual(step(), "REFRESH")
            self.assertEqual(outputs["base"], main)
            advance(30)
            self.assertEqual(outputs["base"], main)
            # A new, independently verified head.
            state = replace(state, pr=replace(state.pr, current=True, head=TAG, history=((TAG, "0.4.9"),)))
            advance(30)
            self.assertEqual(step(), "MERGE")
            self.merge.assert_called_once_with(state.pr)
            self.assertLess(time - start, 3 * HOUR)

    def test_live_drift_halts_merge_label_issue_and_retry(self):
        for state in (
            replace(HELD, pr=replace(HELD.pr, labelled=True)),
            DUE,
            replace(DUE, pr=replace(PR, labelled=True)),
            replace(DUE, pr=None, pending_at=NOW - 25 * HOUR),
            replace(DUE, pr=None, pending_at=NOW - HOUR),
        ):
            self.reviews.return_value = state.pr.reviews if state.pr else ()
            self.ref.return_value = OLD
            self.tag.side_effect = lambda _, v, pr=state.pr: pr is not None and v == "0.4.8"
            with self.assertRaises(train.Advanced):
                self.act(state)
        for write in (self.merge, self.landing, self.report, self.retry_tag):
            write.assert_not_called()

    def test_queue_hold_cannot_authorize_another_action_or_cross_a_pause(self):
        for state in (
            HELD,
            replace(DUE, settings=Settings("paused")),
            replace(DUE, pr=replace(PR, labelled=True)),
            replace(DUE, pr=None, pending_at=NOW - 25 * HOUR),
        ):
            train.act(Path("."), MAIN, state, decide(state), label_only=True)
        with (
            mock.patch.object(train, "workspace_version", return_value="0.4.9"),
            self.assertRaises(train.Advanced),
        ):
            train.act(Path("."), MAIN, DUE, decide(DUE), label_only=True)
        self.landing.assert_not_called()
        with mock.patch.object(train, "workspace_version", return_value="0.4.8"):
            train.act(Path("."), MAIN, DUE, decide(DUE), label_only=True)
        self.landing.assert_called_once_with(28, True)
        for write in (self.merge, self.report, self.retry_tag):
            write.assert_not_called()

    def test_merge_rechecks_main_and_settings_when_the_runner_starts_and_before_writing(self):
        env = {
            "GITHUB_REPOSITORY": "sparq-org/sparq",
            "GITHUB_EVENT_NAME": "schedule",
            "GITHUB_REF": "refs/heads/main",
            "OVERRIDE": "",
            "IMMEDIATE": "false",
            "DRY_RUN": "false",
            "BASE": MAIN,
            "EXPECTED": "MERGE",
            "VERSION": "0.4.9",
            "PREVIOUS": HEAD,
        }
        with (
            mock.patch.object(prepare, "git", return_value=MAIN),
            mock.patch.object(github, "check_app"),
            mock.patch.object(train, "observe", return_value=(DUE, HEAD)) as observe,
            mock.patch.object(train, "live_main", return_value=TAG) as live,
            mock.patch.object(train, "workspace_version", side_effect=["0.4.9", "0.4.8"]),
            redirect_stdout(io.StringIO()) as log,
        ):
            train.run("merge", env, Path("."))
            observe.assert_not_called()
            self.assertIn("main advanced, the next run continues", log.getvalue())
            live.return_value = MAIN
            self.enabled.side_effect = [True, False, False]
            train.run("merge", env, Path("."))
            self.assertIn("PAUSED", log.getvalue())
            self.enabled.side_effect = None
            observe.return_value = (replace(HELD, pr=replace(HELD.pr, labelled=True)), HEAD)
            self.reviews.return_value = (VETO,)
            train.run("merge", env, Path("."))
            self.assertIn("requested changes", log.getvalue())
            self.landing.assert_called_once_with(28, False)
            self.landing.reset_mock()
            self.reviews.return_value = ()
            self.ref.return_value = TAG
            observe.return_value = (DUE, HEAD)
            train.run("merge", env, Path("."))
            self.assertEqual(log.getvalue().count("main advanced, the next run continues"), 2)
        for write in (self.landing, self.merge):
            write.assert_not_called()

    def test_never_use_the_workflow_token_as_fallback(self):
        for value in ("", "read-only"):
            with mock.patch.dict(os.environ, TRAIN_TOKEN=value), self.assertRaises(ValueError):
                self.act()
        self.landing.assert_not_called()
        self.merge.assert_not_called()


class GitHubBoundary(unittest.TestCase):
    def setUp(self):
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.stack.enter_context(
            mock.patch.dict(
                os.environ,
                {
                    "GITHUB_REPOSITORY": "sparq-org/sparq",
                    "GH_TOKEN": "workflow",
                    "TRAIN_TOKEN": "app",
                    "APP_SLUG": "sparq-orchestrator",
                },
            )
        )

    def test_exact_pr_run_and_actual_job_on_this_head(self):
        run = {
            "id": 12,
            "status": "completed",
            "conclusion": "success",
            "event": "pull_request",
            "head_sha": HEAD,
            "head_branch": "release-plz-main",
            "head_repository": {"full_name": "sparq-org/sparq"},
            "pull_requests": [{"number": 28}],
        }
        job = {"name": "ci-fast", "head_sha": HEAD, "status": "completed", "conclusion": "success"}
        with mock.patch.object(github, "listing", side_effect=[[run], [job]]) as listing:
            self.assertTrue(github.ci_fast(28, HEAD))
            self.assertEqual(
                listing.call_args_list,
                [
                    mock.call(
                        "actions/workflows/ci-fast.yml/runs?event=pull_request&head_sha=" + HEAD,
                        "workflow_runs",
                    ),
                    mock.call("actions/runs/12/jobs", "jobs"),
                ],
            )
        for changes in (
            {"event": "push"},
            {"head_sha": TAG},
            {"head_branch": "foreign"},
            {"head_repository": {"full_name": "elsewhere/fork"}},
            {"pull_requests": [{"number": 39}]},
            {"status": "queued"},
            {"conclusion": "failure"},
        ):
            with mock.patch.object(github, "listing", side_effect=[[run | changes], [job]]):
                self.assertFalse(github.ci_fast(28, HEAD))
            with mock.patch.object(github, "listing", return_value=[run | changes]):
                self.assertEqual(github.ci_fast_failed(28, HEAD), changes == {"conclusion": "failure"})
        for jobs in (
            [],
            [job, job],
            [job | {"head_sha": TAG}],
            [job | {"name": "ci-fast advisory"}],
            [job | {"status": "queued"}],
            [job | {"conclusion": "skipped"}],
        ):
            with mock.patch.object(github, "listing", side_effect=[[run], jobs]):
                self.assertFalse(github.ci_fast(28, HEAD))
        with mock.patch.object(github, "listing", return_value=[run, run | {"id": 13, "status": "queued"}]):
            self.assertFalse(github.ci_fast(28, HEAD))

    def test_listing_preserves_pagination_and_refuses_incomplete_data(self):
        pages = [{"total_count": 2, "jobs": [{"id": n}]} for n in (1, 2)]
        with mock.patch.object(github.bot_issues, "gh", return_value=json.dumps(pages)) as gh:
            self.assertEqual(github.listing("actions/runs/123/jobs", "jobs"), [{"id": 1}, {"id": 2}])
            gh.assert_called_once_with(
                "api", "--paginate", "--slurp", "repos/sparq-org/sparq/actions/runs/123/jobs?per_page=100"
            )
        for invalid in ([pages[1]], [], {}, [{"total_count": 0, "jobs": None}], "not json"):
            with (
                mock.patch.object(github.bot_issues, "gh", return_value=json.dumps(invalid)),
                self.assertRaises(ValueError),
            ):
                github.listing("actions/runs/123/jobs", "jobs")
        self.assertEqual(os.environ["GH_TOKEN"], "workflow")

    def test_ordinary_or_unidentified_tokens_cannot_create_pr(self):
        with (
            mock.patch.object(github.bot_issues, "gh", side_effect=OSError("no installation")),
            self.assertRaises(OSError),
        ):
            github.check_app()
        with mock.patch.dict(os.environ, APP_SLUG="different"), self.assertRaises(ValueError):
            github.check_app()
        with mock.patch.object(github.bot_issues, "gh", return_value='{"total_count":1,"repositories":[{}]}'):
            github.check_app()

    def test_ref_and_open_pr_identity_are_exact(self):
        row = {"ref": "refs/tags/v0.4.80", "object": {"sha": HEAD}}
        with mock.patch.object(github, "read", return_value=[row]):
            self.assertEqual(github.ref("tags/v0.4.8"), "")
            self.assertEqual(github.ref("tags/v0.4.80"), HEAD)
        for invalid in ({}, [row, row], [dict(row, object={"sha": "bad"})]):
            with mock.patch.object(github, "read", return_value=invalid), self.assertRaises(ValueError):
                github.ref("tags/v0.4.80")
        with mock.patch.object(github, "listing", return_value=[]):
            self.assertIsNone(github.proposal(""))
        with mock.patch.object(github, "listing", return_value=[{"number": 28}]):
            with mock.patch.object(github, "read", return_value=pull_json()):
                self.assertEqual(github.proposal(HEAD), pull_json())
            for change in (
                {"state": "closed"},
                {"draft": True},
                {"mergeable": "true"},
                {"number": 30},
                {"head": pull_json()["head"] | {"sha": TAG}},
                {"base": pull_json()["base"] | {"ref": "other"}},
                {"head": pull_json()["head"] | {"repo": {"full_name": "fork/sparq"}}},
            ):
                with (
                    mock.patch.object(github, "read", return_value=pull_json() | change),
                    self.assertRaises(ValueError),
                ):
                    github.proposal(HEAD)
        with mock.patch.object(github, "listing", return_value=[{}, {}]), self.assertRaises(ValueError):
            github.proposal(HEAD)

    def test_review_reader_uses_real_author_state_and_commit(self):
        row = {
            "id": 51,
            "submitted_at": VETO.submitted.isoformat(),
            "user": {"login": "jeswr"},
            "state": "CHANGES_REQUESTED",
            "commit_id": OLD,
        }
        with mock.patch.object(github, "listing", return_value=[row, {"state": "PENDING"}]) as read:
            self.assertEqual(github.reviews(28), (VETO,))
            read.assert_called_once_with("pulls/28/reviews")
        for edit in (
            {"state": "??? "},
            {"id": "51"},
            {"submitted_at": "2024-03-02"},
            {"commit_id": "sha"},
            {"user": {"login": ""}},
        ):
            with (
                mock.patch.object(github, "listing", return_value=[row | edit]),
                self.assertRaises(ValueError),
            ):
                github.reviews(28)
        with (
            mock.patch.object(github, "listing", side_effect=OSError("no reviews")),
            self.assertRaises(OSError),
        ):
            github.reviews(28)

    def test_exact_merge_write_and_rejection(self):
        with mock.patch.object(github.bot_issues, "api", return_value={"merged": True}) as api:
            github.merge(PR)
            api.assert_called_once_with(
                "pulls/28/merge",
                "PUT",
                merge_method="squash",
                sha=HEAD,
                commit_title="chore(release): prepare v0.4.9 (#28)",
            )
        with (
            mock.patch.object(github.bot_issues, "api", return_value={"merged": False}),
            self.assertRaises(ValueError),
        ):
            github.merge(PR)

    def test_proposal_explains_automatic_merge_and_holds_on_every_refresh(self):
        with mock.patch.object(github.bot_issues, "api", return_value=pull_json()) as api:
            github.propose(None, "0.4.9")
            body = api.call_args.kwargs["body"]
            for text in (
                "24 hours",
                "all checks pass",
                "request changes",
                "ci/release-train.toml",
                "RELEASE_TRAIN",
            ):
                self.assertIn(text, body)
            api.reset_mock()
            refreshed = pull_json() | {"body": body}
            github.propose(refreshed, "0.4.9")
            api.assert_not_called()
            github.propose(refreshed, "0.5.0")
            api.assert_called_once_with(
                "pulls/28",
                "PATCH",
                title="chore(release): prepare v0.5.0",
                body=body.replace("0.4.9", "0.5.0"),
            )

    def test_opened_pr_and_queue_label(self):
        with mock.patch.object(github.bot_issues, "api", return_value=pull_json()) as api:
            github.propose(None, "0.4.9")
            self.assertEqual(api.call_args.args, ("pulls", "POST"))
            self.assertEqual(api.call_args.kwargs["base"], "main")
            self.assertEqual(api.call_args.kwargs["head"], "release-plz-main")
        with (
            mock.patch.object(github, "listing", return_value=[]),
            mock.patch.object(github.bot_issues, "api", return_value=[{"name": "release:landing"}]) as api,
        ):
            github.landing(28, True)
            self.assertEqual(api.call_args_list[0].args, ("labels", "POST"))
            api.assert_called_with("issues/28/labels", "POST", labels=["release:landing"])
            github.landing(28, False)
            api.assert_called_with("issues/28/labels/release%3Alanding", "DELETE")

    def test_pending_alert_is_one_bot_issue_and_tag_retry_only_dispatches_main(self):
        with (
            mock.patch.object(github.bot_issues, "open_bot_issues", return_value=[]) as read,
            mock.patch.object(github.bot_issues, "api") as api,
        ):
            github.report("red")
            self.assertEqual(api.call_args.args, ("issues", "POST"))
            title, body = api.call_args.kwargs["title"], api.call_args.kwargs["body"]
            read.return_value = [{"title": title, "body": body, "number": 19}]
            api.reset_mock()
            github.report("red")
            api.assert_not_called()
            github.report("still waiting")
            self.assertEqual(api.call_args.args, ("issues/19", "PATCH"))
            self.assertIn("still waiting", api.call_args.kwargs["body"])
            read.side_effect = OSError("unreadable issues")
            with self.assertRaises(OSError):
                github.report("red")
            self.assertEqual(api.call_count, 1)
        with mock.patch.object(github.bot_issues, "gh") as gh:
            github.retry_tag()
            gh.assert_called_once_with(
                "api",
                "-X",
                "POST",
                "repos/sparq-org/sparq/actions/workflows/release-plz.yml/dispatches",
                "-f",
                "ref=main",
            )

    def test_latest_release_or_publish_failures_and_running_tagger(self):
        row = {
            "status": "completed",
            "conclusion": "failure",
            "head_branch": "v0.4.9",
            "head_sha": HEAD,
            "html_url": "https://example.org/run",
        }
        for responses, workflow in (([[row]], "release.yml"), ([[], [row]], "publish.yml")):
            with mock.patch.object(train.main_health, "suite_runs", side_effect=responses):
                self.assertIn(workflow, github.failure("v0.4.9", HEAD))
        for alternative in (
            row | {"head_branch": "main"},
            row | {"head_sha": OLD},
            row | {"status": "in_progress"},
            row | {"conclusion": "success"},
        ):
            with mock.patch.object(train.main_health, "suite_runs", return_value=[alternative]):
                self.assertEqual(github.failure("v0.4.9", HEAD), "")
        with mock.patch.object(train.main_health, "suite_runs", return_value=[row | {"status": "waiting"}]):
            self.assertTrue(github.tagging())

    def test_health_uses_exact_commit_or_latest_main_for_each_suite(self):
        passed = {"head_sha": HEAD, "status": "completed", "conclusion": "success", "head_branch": "main"}
        with (
            mock.patch.object(train.main_health, "SUITES", ("a.yml", "b.yml")),
            mock.patch.object(train.main_health, "suite_runs", return_value=[passed]) as runs,
        ):
            self.assertEqual(github.health(HEAD), ("passed", ""))
            runs.assert_any_call("a.yml", head_sha=HEAD)
            runs.assert_any_call("b.yml", head_sha=HEAD)
            self.assertEqual(github.health(), ("passed", ""))
            runs.assert_any_call("a.yml", head_sha=None)
            runs.return_value = []
            self.assertEqual(github.health(HEAD)[0], "unknown")
            runs.return_value = [dict(passed, status="in_progress", conclusion=None), passed]
            self.assertEqual(github.health()[0], "running")
            self.assertEqual(github.health(HEAD)[0], "unknown")
            running, failed = runs.return_value[0], dict(passed, conclusion="failure")
            with mock.patch.object(train.main_health, "run_state", side_effect=lambda r: {
                None: "unknown", "success": "passed", "failure": "red"}[r["conclusion"]]):
                for earlier, state in (([running, passed], "running"), ([failed, passed], "unknown"), ([], "unknown")):
                    runs.return_value = [running, *earlier]
                    self.assertEqual(github.health()[0], state)
            runs.return_value = [running, passed]
            with self.assertRaises(ValueError):
                github.health(OLD)
            runs.return_value = [dict(passed, conclusion="failure")]
            with (
                mock.patch.object(train.main_health, "job_summary", return_value={"readable": False}),
                self.assertRaises(ValueError),
            ):
                github.health(HEAD)


class Compatibility(unittest.TestCase):
    """Independently vary one input of the older-base proof at a time."""

    def setUp(self):
        self.repo = Path(".")
        self.plan = prepare.Plan(OLD, "v0.4.8", "0.4.8", "0.4.9", NOW.date(), [], {}, {"cli": "a"})
        self.latest = replace(self.plan, base=MAIN)
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.ancestor = self.stack.enter_context(mock.patch.object(branch, "ancestor", return_value=True))
        self.git = self.stack.enter_context(mock.patch.object(branch, "git", return_value=""))
        self.verify = self.stack.enter_context(mock.patch.object(branch, "verify_tree"))
        self.merge = self.stack.enter_context(
            mock.patch.object(
                subprocess, "run", return_value=subprocess.CompletedProcess([], 0, stdout=TAG + "\n")
            )
        )

    def current(self):
        return branch.current(self.repo, HEAD, self.plan, MAIN, self.latest)

    def test_requires_ancestry_all_fingerprints_and_changelog(self):
        self.ancestor.return_value = False
        self.assertFalse(self.current())
        self.ancestor.assert_called_once_with(self.repo, OLD, MAIN)
        self.ancestor.return_value = True
        for changes in (
            {"fingerprints": {"cli": "b"}},
            {"changes": ["extra"]},
            {"current": "0.4.7"},
            {"tag": "v0.4.7"},
        ):
            self.latest = replace(self.plan, base=MAIN, **changes)
            self.assertFalse(self.current(), changes)
        for unknown in ({}, {"cli": None}):
            self.plan = replace(self.plan, fingerprints=unknown)
            self.latest = replace(self.plan, base=MAIN)
            self.assertFalse(self.current())
        self.merge.assert_not_called()

    def test_merge_prediction_checks_conflict_delta_and_pin(self):
        self.assertTrue(self.current())
        self.merge.assert_called_once_with(
            ["git", "-C", ".", "merge-tree", "--write-tree", MAIN, HEAD],
            stdout=subprocess.PIPE,
            text=True,
            check=False,
        )
        self.verify.assert_called_once_with(self.repo, self.latest, TAG)
        self.git.side_effect = ["docs/change.md\0", "pin1", "pin2"]
        self.assertFalse(self.current())
        self.git.side_effect = None
        self.verify.side_effect = branch.Foreign("bad delta")
        self.assertFalse(self.current())
        self.verify.side_effect = None
        self.merge.return_value = subprocess.CompletedProcess([], 1, stdout=TAG)
        self.assertFalse(self.current())
        self.merge.return_value = subprocess.CompletedProcess([], 128, stdout=TAG)
        with self.assertRaises(subprocess.CalledProcessError):
            self.current()
        self.merge.return_value = subprocess.CompletedProcess([], 0, stdout="")
        with self.assertRaisesRegex(ValueError, "merge tree"):
            self.current()

    def test_regenerate_at_original_date_and_version(self):
        with mock.patch.object(branch, "prepare") as regen:
            for edit in ({"version": "0.5.0"}, {"day": NOW.date() + timedelta(days=1)}):
                self.latest = replace(self.plan, base=MAIN, **edit)
                regen.return_value = replace(self.plan, base=MAIN)
                self.assertTrue(self.current())
                regen.assert_called_once_with(self.repo, MAIN, "0.4.9", NOW.date())
                regen.reset_mock()
            regen.side_effect = prepare.NoChanges
            self.assertFalse(self.current())


class GitBoundary(Repository):
    """Exercise both sides of the unprivileged patch with real, local Git objects."""

    def setUp(self):
        super().setUp()
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.stack.enter_context(
            mock.patch.dict(
                os.environ,
                {
                    "GH_TOKEN": "workflow",
                    "TRAIN_TOKEN": "installation",
                    "GIT_ALLOW_PROTOCOL": "file",
                },
            )
        )
        self.main = self.commit(
            "fix(core): new source (#45)",
            **{"crates/engine/src/lib.rs": "new", "ci/release-train.toml": 'state = "on"\n'},
        )
        self.patch = self.repo / "release.patch"
        self.info = branch.Generation(self.main, "0.4.9", int(NOW.timestamp()), 145, 2)
        self.env = {
            "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": self.base,
            "BASE": self.main,
            "GITHUB_EVENT_NAME": "workflow_dispatch",
            "GITHUB_REPOSITORY": "sparq-org/sparq",
            "GITHUB_RUN_ID": "145",
            "BUILD_ATTEMPT": "2",
            "VERSION": "0.4.9",
            "PREVIOUS": "",
            "STAMP": str(self.info.stamp),
            "RUNNER_TEMP": str(self.repo),
            "OVERRIDE": "",
            "IMMEDIATE": "false",
            "DRY_RUN": "false",
        }
        self.runs = {}

    def stage(self, info=None):
        info = info or self.info
        plan = prepare.prepare(self.repo, info.base, info.version, info.when.date())
        with redirect_stdout(io.StringIO()):
            prepare.install(self.repo, plan)
        self.write(PIN, NEXT_PIN)
        name = branch.patch_for_build(self.repo, info, self.patch)
        tree = branch.apply_patch(self.repo, plan, self.patch)
        self.runs[info.run] = (info, name)
        return plan, tree, name

    def evidence(self, repo, info, tree):
        self.assertEqual(repo, self.repo)
        if self.runs.get(info.run) != (info, info.artifact(tree)):
            raise branch.Foreign("unattested tree")

    def mocks(self, **values):
        return {
            key: self.stack.enter_context(mock.patch.object(github, key, return_value=value))
            for key, value in values.items()
        }

    def train_pr(self, version="0.4.9"):
        info = replace(self.info, version=version)
        plan, tree, _ = self.stage(info)
        self.git("restore", "--", *plan.files, PIN)
        head = branch.create_commit(self.repo, info, tree)
        pr = pull_json()
        pr["head"]["sha"] = head
        pr["title"] = f"chore(release): prepare v{version}"
        calls = self.mocks(
            ref="",
            proposal=pr,
            pull=pr,
            reviews=(),
            failure="",
            build_evidence=None,
            ci_fast=True,
            health=("passed", ""),
            check_app=None,
            landing=None,
            merge=None,
            report=None,
            retry_tag=None,
        )
        calls["build_evidence"].side_effect = self.evidence

        def remote(name):
            if name == "heads/main":
                return self.main
            if name == "heads/release-plz-main":
                return head
            return train.local_ref(self.repo, name)

        calls["ref"].side_effect = remote
        self.stack.enter_context(mock.patch.object(train.guard, "_http_get_json", return_value=(None, None)))
        return plan, head, calls

    def test_observe_and_merge_at_exact_head_including_version_override(self):
        plan, head, calls = self.train_pr("0.6.0")
        later = datetime.now(timezone.utc) + 25 * HOUR
        state, previous = train.observe(self.repo, later, Settings())
        self.assertEqual((previous, state.pr.head, state.target), (head, head, "0.6.0"))
        self.assertEqual(state.pr.history, ((head, "0.6.0"),))
        self.assertTrue(state.pr.current and state.interval_ok)
        self.assertEqual(decide(state).action, "MERGE")
        calls["ci_fast"].assert_called_once_with(28, head)
        calls["health"].assert_called_once_with()
        env = self.env | {"EXPECTED": "MERGE", "PREVIOUS": head, "VERSION": plan.version}
        with mock.patch.object(train, "datetime", wraps=datetime) as clock, redirect_stdout(io.StringIO()):
            clock.now.return_value = later
            train.run("merge", env, self.repo)
            calls["check_app"].assert_called_once()
            calls["landing"].assert_called_once_with(28, True)
            calls["merge"].assert_called_once_with(state.pr)
            calls["merge"].reset_mock()
            for difference in ({"PREVIOUS": OLD}, {"VERSION": "0.5.0"}, {"EXPECTED": "REFRESH"}):
                with self.assertRaisesRegex(ValueError, "decision changed"):
                    train.run("merge", env | difference, self.repo)
            with self.assertRaisesRegex(ValueError, "decision changed"):
                train.run("merge", env | {"RELEASE_TRAIN": "paused"}, self.repo)
            calls["merge"].assert_not_called()

    def test_stale_shipments_cannot_hide_behind_an_unchanged_merged_list(self):
        plan, head, calls = self.train_pr()
        now = datetime.now(timezone.utc) + 25 * HOUR
        self.main = self.commit("docs: unrelated", **{"docs/other.md": "text"})
        current, _ = train.observe(self.repo, now, Settings())
        self.assertTrue(current.pr.current)
        self.main = self.commit("chore: update wrapper", **{"js/src/index.ts": "a new wrapper"})
        self.assertEqual(prepare.prepare(self.repo).changes, plan.changes)
        changed, previous = train.observe(self.repo, now, Settings())
        self.assertEqual(previous, head)
        self.assertFalse(changed.pr.current)
        self.assertEqual((decide(changed).action, decide(changed).landing), ("REFRESH", True))
        calls["merge"].assert_not_called()

    def test_main_input_change_forces_refresh_even_with_identical_fingerprints(self):
        plan, _, calls = self.train_pr()
        now = datetime.now(timezone.utc) + 25 * HOUR
        self.main = self.commit("docs: release notes", **self.edit("CHANGELOG.md", "Keep", "Preserve"))
        self.assertEqual(prepare.prepare(self.repo).fingerprints, plan.fingerprints)
        state, _ = train.observe(self.repo, now, Settings())
        self.assertFalse(state.pr.current)
        self.assertEqual(decide(state).action, "REFRESH")
        # A stale but due PR reads the suites too: red main keeps the queue label off.
        calls["health"].return_value = ("red", "a suite failed")
        state, _ = train.observe(self.repo, now, Settings())
        self.assertEqual((decide(state).action, decide(state).landing), ("NOTHING", False))
        calls["merge"].assert_not_called()
        calls["ci_fast"].assert_not_called()

    def test_foreign_proposal_and_orphan_branch_stop_the_train(self):
        _, head, calls = self.train_pr()
        pr = calls["proposal"].return_value
        now = datetime.now(timezone.utc) + 25 * HOUR
        for fields, reason in (
            ({"user": {"login": "jeswr", "type": "User"}}, "not opened"),
            ({"user": {"login": "other", "type": "User"}}, "not opened"),
            ({"title": "another title"}, "title"),
        ):
            calls["proposal"].return_value = pr | fields
            state, _ = train.observe(self.repo, now, Settings())
            self.assertEqual(decide(state).action, "WAIT_PENDING")
            self.assertIn(reason, decide(state).issue)
        calls["proposal"].return_value = None
        state, previous = train.observe(self.repo, now, Settings())
        self.assertEqual((decide(state).action, previous), ("REFRESH", head))
        calls["build_evidence"].side_effect = branch.Foreign("unknown build")
        state, _ = train.observe(self.repo, now, Settings())
        self.assertIn("unknown build", decide(state).issue)
        calls["merge"].assert_not_called()

    def test_proposal_job_applies_the_build_jobs_exact_artifact(self):
        plan, tree, artifact = self.stage()
        output = self.repo / "outputs"
        env = self.env | {"GITHUB_OUTPUT": str(output)}
        with mock.patch.dict(os.environ, env):
            train.run("patch", env, self.repo)
        self.assertEqual(output.read_text(), f"artifact={artifact}\nattempt=2\n")
        self.git("restore", "--", *plan.files, PIN)
        calls = self.mocks(ref="", proposal=None, check_app=None, propose=None)
        calls["ref"].side_effect = lambda n: self.main if n == "heads/main" else train.local_ref(self.repo, n)
        with mock.patch.object(branch, "push") as push:
            train.run("propose", env | {"ARTIFACT": artifact}, self.repo)
            push.assert_called_once_with(self.repo, branch.create_commit(self.repo, self.info, tree), "")
        calls["propose"].assert_called_once_with(None, "0.4.9")
        self.assertEqual(self.git("diff", "--name-only"), "")

    def test_nothing_then_a_manual_version_uses_the_pending_tag_job(self):
        self.main = self.commit("revert: no net difference", **{"crates/engine/src/lib.rs": "engine"})
        calls = self.mocks(
            ref="",
            failure="",
            check_app=None,
            health=("passed", ""),
            tagging=False,
            retry_tag=None,
            report=None,
            proposal=None,
        )
        calls["ref"].side_effect = lambda n: self.main if n == "heads/main" else train.local_ref(self.repo, n)
        state, _ = train.observe(self.repo, datetime.now(timezone.utc), Settings())
        self.assertEqual(decide(state).action, "NOTHING")
        calls["proposal"].assert_not_called()
        self.main = self.commit("manual release", **self.edit("Cargo.toml", "0.4.8", "0.4.9"))
        env = self.env | {"BASE": self.main, "EXPECTED": "WAIT_PENDING", "VERSION": ""}
        with redirect_stdout(io.StringIO()):
            train.run("merge", env, self.repo)
        calls["health"].assert_called_once_with(self.main)
        calls["retry_tag"].assert_called_once_with()
        calls["report"].assert_not_called()
        calls["check_app"].assert_not_called()

    def test_allow_list_and_inputs_invalidating_a_refresh(self):
        for path in (
            PIN,
            "README.md",
            "CHANGELOG.md",
            "docs/release.md",
            "Cargo.toml",
            "some/workspace/Cargo.lock",
            "js/package.json",
            "package-lock.json",
            "app/tauri.conf.json",
            "crates/py/pyproject.toml",
            branch.DELTA,
        ):
            self.assertTrue(branch.allowed(path), path)
        for path in (
            ".github/Cargo.toml",
            "crates/engine/src/lib.rs",
            "scripts/prepare.py",
            "js/src/index.ts",
            "../package.json",
            "x/../Cargo.lock",
            "x//Cargo.lock",
            "bin/run.sh",
            "/Cargo.lock",
            "docs/README.md",
            ".git/config",
            ".github\\Cargo.toml",
        ):
            self.assertFalse(branch.allowed(path), path)
        for path in (
            "zk/sparql-evaluator/host/src/lib.rs",
            "Cargo.toml",
            "changed/Cargo.lock",
            "package-lock.json",
            "docs/package.json",
            "CHANGELOG.md",
            "rust-toolchain.toml",
            "scripts/release_prepare.py",
            "scripts/lib/release_cargo.py",
            "scripts/release_content.py",
            "vendor/spargebra/src/lib.rs",
            "zk/Nargo.toml",
            ".github/example/Cargo.toml",
        ):
            self.assertTrue(branch.refresh_input(path), path)
        self.assertFalse(branch.refresh_input("docs/unrelated.md"))

    def test_exact_patch_regeneration_single_commit_and_lease(self):
        plan, tree, name = self.stage()
        self.assertTrue(name.startswith("release-patch-2-"))
        self.assertTrue(name.endswith("-none-" + tree))
        self.git("restore", "--", *plan.files, PIN)
        before = self.git("write-tree")
        self.assertEqual(branch.apply_patch(self.repo, plan, self.patch), tree)
        self.assertEqual(self.git("write-tree"), before)
        head = branch.create_commit(self.repo, self.info, tree)
        self.assertEqual(branch.generation(self.repo, head), self.info)
        self.assertEqual(self.git("show", "-s", "--format=%P", head), self.main)
        self.assertEqual(self.git("show", "-s", "--format=%an", head), "sparq-orchestrator[bot]")
        for previous in ("", OLD):
            with mock.patch.object(subprocess, "run") as call:
                original_push(self.repo, head, previous)
                self.assertIn(
                    "--force-with-lease=refs/heads/release-plz-main:" + previous, call.call_args.args[0]
                )
                self.assertEqual(
                    call.call_args.args[0][-2:], ["origin", head + ":refs/heads/release-plz-main"]
                )
                self.assertNotIn("--force", call.call_args.args[0])
        with self.assertRaises(ValueError):
            original_push(self.repo, head, "not a lease")

    def test_source_extra_allowed_path_mode_drift_and_pin_are_rejected(self):
        plan, _, _ = self.stage()
        for path, content in (
            ("crates/engine/src/lib.rs", "non-version change"),
            (".github/workflows/build-matrix.yml", "foreign change"),
            ("README.md", "not the generated bytes"),
            ("js/unrelated/package.json", "extra file"),
            (PIN, "{}"),
            (PIN, json.dumps(NEXT_PIN)),
        ):
            with self.subTest(path=path, content=content[:8]):
                previous = (self.repo / path).read_bytes()
                self.write(path, content)
                with self.assertRaisesRegex(branch.Foreign, path):
                    branch.patch_for_build(self.repo, self.info, self.patch)
                self.write(path, previous)
        (self.repo / "README.md").chmod(0o755)
        with self.assertRaisesRegex(branch.Foreign, "mode"):
            branch.patch_for_build(self.repo, self.info, self.patch)
        (self.repo / "README.md").chmod(0o644)
        self.git("restore", "--", PIN)
        with self.assertRaisesRegex(branch.Foreign, "file set"):
            branch.patch_for_build(self.repo, self.info, self.patch)
        self.assertEqual(plan.base, self.main)

    def test_veto_survives_regenerated_head_and_new_version_on_same_pr(self):
        first, tree, _ = self.stage()
        old = branch.create_commit(self.repo, self.info, tree)
        self.git("restore", "--", *first.files, PIN)
        next_base = self.commit("perf: another merge", **{"js/src/index.ts": "edit"})
        info = replace(self.info, base=next_base, previous=old, run=198, stamp=self.info.stamp + 60)
        plan, new_tree, _ = self.stage(info)
        head = branch.create_commit(self.repo, info, new_tree)
        self.git("restore", "--", *plan.files, PIN)
        newer = replace(info, version="0.5.0", previous=head, run=199)
        updated, updated_tree, _ = self.stage(newer)
        bumped = branch.create_commit(self.repo, newer, updated_tree)
        self.git("restore", "--", *updated.files, PIN)
        with (
            mock.patch.object(github, "build_evidence", side_effect=self.evidence) as proof,
            mock.patch.object(github, "reviews", return_value=(VETO,)) as reviews,
            mock.patch.object(github, "ci_fast", return_value=True),
        ):
            for sha, version in ((old, "0.4.9"), (head, "0.4.9"), (bumped, "0.5.0")):
                pr = pull_json() | {"title": f"chore(release): prepare v{version}"}
                proposal = train.inspect_pr(self.repo, pr, sha, next_base, None, Settings())
                reviews.assert_called_with(28)
                self.assertEqual(proposal.history, ((sha, version),))
                d = decide(replace(DUE, pr=proposal, target=version))
                self.assertIn("requested changes", d.reason)
                self.assertFalse(d.landing)
                self.assertNotEqual(d.action, "MERGE")
            self.assertEqual(proof.call_count, 3)
            imposter = self.git("commit-tree", tree, "-p", self.main, "-m", self.info.message())
            with self.assertRaisesRegex(branch.Foreign, "author"):
                train.verified(self.repo, imposter, next_base)
            # A canonical author alone cannot substitute an arbitrary tree.
            altered = branch.create_commit(self.repo, info, tree)
            self.runs[198] = (info, info.artifact(tree))
            with self.assertRaises(branch.Foreign):
                train.verified(self.repo, altered, next_base)
            with self.assertRaisesRegex(branch.Foreign, "unattested"):
                train.verified(self.repo, head, next_base)

    def test_bad_history_is_distinct_from_unreadable_git(self):
        self.assertFalse(branch.ancestor(self.repo, "not-a-sha", self.main))
        with (
            mock.patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 128)),
            self.assertRaises(subprocess.CalledProcessError),
        ):
            branch.ancestor(self.repo, self.base, self.main)
        with mock.patch.object(
            subprocess, "run", side_effect=[subprocess.CompletedProcess([], 1), None]
        ) as call:
            train.read_commit(self.repo, OLD)
            self.assertEqual(
                call.call_args.args[0][-5:], ["fetch", "--no-tags", "--no-write-fetch-head", "origin", OLD]
            )
            self.assertTrue(call.call_args.kwargs["check"])

    def test_main_build_evidence_binds_pin_predecessor_and_workflow(self):
        info = self.info
        row = {
            "path": ".github/workflows/release-train.yml",
            "event": "schedule",
            "head_repository": {"full_name": "sparq-org/sparq"},
            "head_branch": "main",
            "head_sha": self.base,  # event SHA before the runner checked out main
        }
        artifact = {"name": info.artifact(TAG), "expired": False}
        with (
            mock.patch.object(github, "read", return_value=row) as read,
            mock.patch.object(github, "listing", return_value=[artifact]) as listing,
        ):
            github.build_evidence(self.repo, info, TAG)
            listing.assert_called_once_with(
                "actions/runs/145/artifacts?name=" + artifact["name"], "artifacts"
            )
            for edit in (
                {"event": "pull_request"},
                {"head_branch": "release-plz-main"},
                {"path": ".github/workflows/other.yml"},
                {"head_sha": self.commit("later", **{"docs/later.md": "later"})},
                {"head_repository": {"full_name": "elsewhere/fork"}},
            ):
                read.return_value = row | edit
                with self.assertRaises(branch.Foreign):
                    github.build_evidence(self.repo, info, TAG)
            read.return_value = row
            for other_info, other_tree in (
                (replace(info, previous=OLD), TAG),
                (replace(info, base=self.base), TAG),
                (info, HEAD),
            ):
                with self.assertRaises(branch.Foreign):
                    github.build_evidence(self.repo, other_info, other_tree)
            for invalid in ([], [artifact, artifact], [artifact | {"expired": True}]):
                listing.return_value = invalid
                with self.assertRaises(branch.Foreign):
                    github.build_evidence(self.repo, info, TAG)

    def test_propose_rechecks_the_actual_branch_before_writing(self):
        plan, tree, name = self.stage()
        self.git("restore", "--", *plan.files, PIN)
        calls = self.mocks(check_app=None, ref="", proposal=None, propose=None, report=None)
        with (
            mock.patch.object(train, "tip", return_value=self.main),
            mock.patch.object(train, "tag_exists", side_effect=lambda _, v: v == "0.4.8"),
            mock.patch.object(branch, "push") as push,
        ):
            train.propose(self.repo, self.info, self.patch, name)
            push.assert_called_once_with(self.repo, branch.create_commit(self.repo, self.info, tree), "")
            calls["propose"].assert_called_once_with(None, "0.4.9")
            push.reset_mock()
            calls["ref"].return_value = self.main  # ordinary commit on the proposal branch
            with self.assertRaises(branch.Foreign):
                train.propose(self.repo, self.info, self.patch, name)
            calls["report"].assert_not_called()
            with self.assertRaisesRegex(ValueError, "downloaded patch"):
                train.propose(self.repo, self.info, self.patch, "wrong-artifact")
            with mock.patch.object(train, "verified"), self.assertRaisesRegex(ValueError, "branch changed"):
                train.propose(self.repo, self.info, self.patch, name)
            push.assert_not_called()

    def test_interval_guard_is_applied_to_the_candidate_and_not_the_tagged_version(self):
        plan = prepare.prepare(self.repo)
        last = datetime.fromisoformat(
            self.git("for-each-ref", "--format=%(creatordate:iso-strict)", "refs/tags/v0.4.8")
        )
        fetch = mock.Mock(return_value=(None, None))
        self.assertFalse(train.interval(self.repo, plan, last + HOUR, fetch))
        self.assertTrue(train.interval(self.repo, plan, last + 24 * HOUR, fetch))
        self.assertEqual(fetch.call_count, 2)
        fetch.return_value = (None, "invalid registry response")
        with self.assertRaisesRegex(ValueError, "indeterminate"):
            train.interval(self.repo, plan, last + 24 * HOUR, fetch)

    def test_real_tag_state_and_manual_version_commit(self):
        self.assertTrue(train.local_ref(self.repo, "tags/v0.4.8"))
        self.assertFalse(train.local_ref(self.repo, "tags/v0.4.80"))
        remote = self.mocks(ref="", failure="", proposal=None, health=("passed", ""))
        remote["ref"].side_effect = lambda ref: (
            self.main if ref == "heads/main" else train.local_ref(self.repo, ref)
        )
        later = datetime.now(timezone.utc) + 25 * HOUR
        state, previous = train.observe(self.repo, later, Settings())
        self.assertEqual((decide(state).action, state.target, previous), ("REFRESH", "0.4.9", ""))
        remote["failure"].return_value = "release.yml failed"
        self.assertEqual(decide(train.observe(self.repo, later, Settings())[0]).issue, "release.yml failed")
        self.main = self.commit("private version", **self.edit("Cargo.toml", "0.4.8", "0.4.9"))
        version_commit = self.main
        self.main = self.commit("docs: after version", **{"docs/new.md": "docs"})
        with (
            mock.patch.object(github, "health", return_value=("passed", "")) as health,
            mock.patch.object(github, "tagging", return_value=False),
        ):
            state, _ = train.observe(self.repo, later, Settings())
            health.assert_called_once_with(version_commit)
            self.assertTrue(decide(state).retry_tag)
        remote["ref"].side_effect = None
        remote["ref"].return_value = OLD
        with self.assertRaisesRegex(ValueError, "changed since checkout"):
            train.tag_exists(self.repo, "0.4.8")

    def test_file_switch_is_exact_and_both_controls_apply(self):
        path = "ci/release-train.toml"
        self.assertTrue(train.enabled(self.repo, self.main))
        self.assertFalse(train.enabled(self.repo, self.base))  # absent, even though present in checkout
        for value in (
            'state = "paused"',
            'state = "ON"',
            "state = true",
            'state = "on"\nextra = "unknown"',
            "bad",
            b"\xff",
        ):
            sha = self.commit("settings", **{path: value})
            config = train.settings_at(self.repo, sha, {"RELEASE_TRAIN": "on"})
            self.assertEqual(decide(replace(DUE, settings=config)).action, "PAUSED")
            self.assertEqual(decide(replace(DUE, settings=config, pr=None)).action, "PAUSED")
        with mock.patch.object(prepare, "git", side_effect=OSError):
            self.assertFalse(train.enabled(self.repo, self.main))
        self.assertEqual(train.settings_at(self.repo, self.main, {"RELEASE_TRAIN": "paused"}).train, "paused")
        self.assertEqual(
            train.settings_at(self.repo, self.main, {"RELEASE_MAINTAINER": "alice"}),
            Settings("", "alice"),
        )

    def test_decide_restarts_with_new_code_and_base_then_stops_after_three_attempts(self):
        # Fetch only from the fixture's local main. Re-enter the job instead of
        # replacing the test process. A stale decision must emit no outputs.
        self.git("remote", "add", "origin", str(self.repo))
        second = self.commit("docs: change", **{"docs/new.md": "A"})
        third = self.commit("docs: another change", **{"docs/new.md": "B"})
        self.git("checkout", "--quiet", "--detach", self.main)
        output = self.repo / "outputs"
        summary = self.repo / "summary"
        env = self.env | {"GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": str(summary)}
        seen = []

        def reenter(executable, command, values):
            self.assertEqual(command, [sys.executable, str(self.repo / "scripts/release_train.py"), "decide"])
            self.assertFalse(output.exists())
            seen.append(values["DECISION_ATTEMPT"])
            self.assertLessEqual(len(seen), 2)
            train.run("decide", values, self.repo)

        with (
            mock.patch.dict(os.environ, env),
            mock.patch.object(train.os, "execve", side_effect=reenter),
            mock.patch.object(train, "observe", return_value=(DUE, HEAD)) as observe,
            mock.patch.object(train, "tip", side_effect=[second, third]),
        ):
            train.run("decide", env, self.repo)
            self.assertEqual([c.kwargs["main"] for c in observe.call_args_list], [self.main, third])
            self.assertEqual(seen, ["2"])
            self.assertEqual(output.read_text().splitlines()[0], "action=MERGE")
            self.assertIn("base=" + third, output.read_text())
        output.unlink()
        seen.clear()
        with (
            mock.patch.dict(os.environ, env),
            mock.patch.object(train.os, "execve", side_effect=reenter),
            mock.patch.object(train, "observe", return_value=(DUE, HEAD)),
            mock.patch.object(train, "tip", return_value=OLD),
        ):
            train.run("decide", env, self.repo)
            self.assertEqual(seen, ["2", "3"])
            self.assertEqual(output.read_text().splitlines()[0], "action=WAIT")
            self.assertIn("act=true", output.read_text())
            self.assertIn("main advanced", summary.read_text())

    def test_newer_main_merge_preserves_unrelated_prose_and_checks_exact_head(self):
        plan, head, calls = self.train_pr()
        self.main = self.commit(
            "docs: edit prose",
            **{
                **self.edit("README.md", "Keep 0.4.8", "Unrelated prose"),
                "docs/other.md": "More prose",
                "crates/sparq-core/README.md": "Documentation",
            },
        )
        self.git("checkout", "--quiet", "--detach", plan.base)
        env = self.env | {"EXPECTED": "MERGE", "PREVIOUS": head}
        with mock.patch.object(train, "datetime", wraps=datetime) as clock:
            clock.now.return_value = datetime.now(timezone.utc) + 25 * HOUR
            train.run("merge", env, self.repo)
            calls["merge"].assert_called_once()
            self.assertEqual(calls["merge"].call_args.args[0].head, head)
            calls["merge"].reset_mock()
            calls["landing"].reset_mock()
            self.git("checkout", "--quiet", "main")
            self.main = self.commit("hold", **{"ci/release-train.toml": 'state = "paused"'})
            self.git("checkout", "--quiet", "--detach", plan.base)
            train.run("merge", env, self.repo)
            calls["merge"].assert_not_called()
            calls["landing"].assert_not_called()
            calls["health"].assert_called_once()

    def test_older_proposal_uses_same_current_check_and_waits_before_write(self):
        plan, tree, artifact = self.stage()
        self.git("restore", "--", *plan.files, PIN)
        newer = self.commit("docs: unrelated", **{"docs/other.md": "A"})
        changed = self.commit("chore: change shipped content", **{"js/src/index.ts": "B"})
        self.git("checkout", "--quiet", "--detach", plan.base)
        calls = self.mocks(ref="", proposal=None, check_app=None, propose=None)
        calls["ref"].side_effect = lambda name: train.local_ref(self.repo, name)
        env = self.env | {"ARTIFACT": artifact}
        with mock.patch.object(branch, "push") as push:
            with mock.patch.object(train, "tip", return_value=newer):
                train.run("propose", env, self.repo)
                push.assert_called_once_with(self.repo, branch.create_commit(self.repo, self.info, tree), "")
                calls["propose"].assert_called_once_with(None, "0.4.9")
            push.reset_mock()
            calls["propose"].reset_mock()
            # A stale proposal opens unless its version already has a PR, which can hold the queue.
            for pr in (None, pull_json() | {"title": branch.title("0.4.10")}):
                calls["proposal"].return_value = pr
                with mock.patch.object(train, "tip", return_value=changed):
                    train.run("propose", env, self.repo)
                push.assert_called_once_with(self.repo, branch.create_commit(self.repo, self.info, tree), "")
                calls["propose"].assert_called_once_with(pr, "0.4.9")
                push.reset_mock()
                calls["propose"].reset_mock()
            calls["proposal"].return_value = pull_json()
            for tips in ([changed, changed], [self.base, self.base], [self.main, newer]):
                with mock.patch.object(train, "tip", side_effect=tips), redirect_stdout(io.StringIO()) as log:
                    train.run("propose", env, self.repo)
                    push.assert_not_called()
                    calls["propose"].assert_not_called()
                    self.assertIn("main advanced, the next run continues", log.getvalue())
        for job in ("patch", "propose", "merge"):
            with self.assertRaisesRegex(ValueError, "decision commit"):
                train.run(job, env | {"BASE": newer}, self.repo)

    def test_entry_point_summary_dry_run_and_wrong_ref(self):
        env = self.env | {
            "DRY_RUN": "true",
            "GITHUB_OUTPUT": str(self.repo / "outputs"),
            "GITHUB_STEP_SUMMARY": str(self.repo / "summary"),
        }
        with (
            mock.patch.dict(os.environ, env),
            mock.patch.object(train, "ROOT", self.repo),
            mock.patch.object(train, "tip", return_value=self.main),
            mock.patch.object(train, "observe", return_value=(DUE, HEAD)),
            mock.patch.object(train, "act") as write,
            redirect_stdout(io.StringIO()),
            redirect_stderr(io.StringIO()),
        ):
            self.assertEqual(train.main(["decide"]), 0)
            self.assertIn("MERGE", (self.repo / "summary").read_text())
            self.assertIn("dry_run=true\nact=true\nagain=true", (self.repo / "outputs").read_text())
            for job in ("merge", "propose"):
                self.assertEqual(train.main([job]), 1)
            with mock.patch.dict(os.environ, GITHUB_EVENT_NAME="pull_request"):
                self.assertEqual(train.main(["decide"]), 1)
            with mock.patch.dict(os.environ, GITHUB_REF="refs/heads/not-main"):
                self.assertEqual(train.main(["decide"]), 1)
            with mock.patch.dict(os.environ, GITHUB_SHA=self.commit("later", **{"docs/later.md": "later"})):
                self.git("checkout", "--quiet", "--detach", self.main)
                self.assertEqual(train.main(["decide"]), 1)
            write.assert_not_called()


if __name__ == "__main__":
    unittest.main()
