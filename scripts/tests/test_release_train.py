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
    approved,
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
REVIEW = github.Review("jeswr", "APPROVED", HEAD, NOW - HOUR, 51)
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
    False,
    (),
    ((HEAD, "0.4.9"),),
)
DUE = State(
    NOW, "0.4.8", Settings(), NOW - 24 * HOUR, target="0.4.9", pr=PR, health="passed", interval_ok=True
)
READY = replace(DUE, pr=replace(PR, reviews=(REVIEW,)))


def pull_json():
    return {
        "number": 28,
        "state": "open",
        "draft": False,
        "mergeable": True,
        "title": "chore(release): prepare v0.4.9",
        "body": "",
        "labels": [],
        "requested_reviewers": [],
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
        self.assertEqual(decide(replace(DUE, pr=None, settings=Settings("paused"))).action, "REFRESH")
        refusal = decide(replace(DUE, foreign="unowned commit"))
        self.assertEqual((refusal.action, refusal.issue), ("WAIT_PENDING", "unowned commit"))

    def test_daily_interval_on_every_day_exact_boundary_even_with_now(self):
        for offset in range(7):
            now = NOW + offset * 24 * HOUR
            self.assertEqual(decide(replace(DUE, now=now, last_tag_at=now - 24 * HOUR)).action, "ASK")
        for state in (DUE, READY, replace(DUE, settings=Settings(approval="auto"))):
            for immediate in (True, False):
                early = replace(
                    state, last_tag_at=NOW - 24 * HOUR + timedelta(seconds=1), immediate=immediate
                )
                self.assertEqual(decide(early).action, "NOTHING")
        self.assertEqual(decide(replace(DUE, last_tag_at=None)).action, "NOTHING")

    def test_daily_refresh_and_approved_stale_refresh(self):
        stale = replace(PR, current=False)
        self.assertEqual(decide(replace(DUE, pr=stale)).action, "NOTHING")
        self.assertEqual(decide(replace(DUE, pr=stale, immediate=True)).action, "REFRESH")
        self.assertEqual(
            decide(replace(DUE, pr=replace(stale, generated_at=NOW - 24 * HOUR))).action, "REFRESH"
        )
        approved_stale = replace(stale, reviews=(REVIEW,))
        d = decide(replace(DUE, pr=approved_stale, health="red"))
        self.assertEqual((d.action, d.landing), ("REFRESH", True))
        changed_version = decide(replace(DUE, target="0.5.0", pr=approved_stale))
        self.assertEqual((changed_version.action, changed_version.landing), ("REFRESH", False))
        self.assertEqual(decide(replace(DUE, pr=replace(stale, requested=True))).action, "NOTHING")

    def test_only_request_once_when_both_checks_green_and_app_authored(self):
        self.assertEqual(decide(DUE).action, "ASK")
        self.assertIn("v0.4.9", decide(DUE).reason)
        for state in (
            replace(DUE, health="red"),
            replace(DUE, health="unknown"),
            replace(DUE, pr=replace(PR, checks_passed=False)),
            replace(DUE, pr=replace(PR, requested=True)),
            replace(DUE, pr=replace(PR, author="other")),
            replace(DUE, pr=replace(PR, reviews=None)),
        ):
            self.assertEqual(decide(state).action, "NOTHING")
        refusal = decide(replace(DUE, pr=replace(PR, author="Jeswr")))
        self.assertIn("cannot approve", refusal.reason)
        self.assertEqual(refusal.action, "NOTHING")

    def test_pause_and_unknown_settings_never_land(self):
        self.assertEqual(decide(replace(READY, settings=None)).action, "PAUSED")
        for value in ("paused", "Paused", "ON", "off", "false", "on ", "pausd"):
            settings = Settings(value, "auto")
            for state in (DUE, READY):
                result = decide(replace(state, settings=settings))
                self.assertEqual(result.action, "PAUSED")
                self.assertFalse(result.landing)
                self.assertIn("holds the scheduled release", result.reason)
        for values in ({}, {"RELEASE_TRAIN": ""}, {"RELEASE_TRAIN": "on"}):
            self.assertEqual(decide(replace(READY, settings=Settings.read(values))).action, "MERGE")
        for key in ("RELEASE_TRAIN", "RELEASE_APPROVAL", "RELEASE_MAINTAINER"):
            with self.assertRaises(TypeError):
                Settings.read({key: None})
        with self.assertRaises(ValueError):
            Settings.read({"RELEASE_MAINTAINER": "a\nb"})

    def test_exact_auto_and_default_require_human(self):
        for values in (
            {},
            {"RELEASE_APPROVAL": "Auto"},
            {"RELEASE_APPROVAL": "auto "},
            {"RELEASE_APPROVAL": "aut0"},
            {"RELEASE_APROVAL": "auto"},
        ):
            self.assertEqual(decide(replace(DUE, settings=Settings.read(values))).action, "ASK")
        auto = Settings.read({"RELEASE_APPROVAL": "auto"})
        self.assertEqual(decide(replace(DUE, settings=auto)).action, "MERGE")
        self.assertFalse(approved(replace(PR, reviews=None), auto, "0.4.9"))
        self.assertFalse(approved(replace(PR, history=()), auto, "0.4.9"))
        self.assertFalse(approved(replace(PR, author="jeswr"), auto, "0.4.9"))

    def test_only_latest_non_dismissed_review_by_the_configured_login(self):
        for reviews in (
            (),
            (replace(REVIEW, login="someone"),),
            (replace(REVIEW, state="DISMISSED"),),
            (REVIEW, replace(REVIEW, state="CHANGES_REQUESTED", id=52)),
            (replace(REVIEW, state="COMMENTED", submitted=NOW), REVIEW),
            (replace(REVIEW, commit=OLD),),
        ):
            self.assertFalse(approved(replace(PR, reviews=reviews), Settings(), "0.4.9"))
        mixed = (
            replace(REVIEW, login="someone", state="CHANGES_REQUESTED", id=58),
            replace(REVIEW, state="DISMISSED", id=71),
            REVIEW,
        )
        self.assertTrue(approved(replace(PR, reviews=mixed), Settings(), "0.4.9"))
        config = Settings.read({"RELEASE_MAINTAINER": "Owner"})
        self.assertFalse(approved(READY.pr, config, "0.4.9"))
        self.assertTrue(approved(replace(PR, reviews=(replace(REVIEW, login="owner"),)), config, "0.4.9"))

    def test_review_chain_cannot_cross_a_change_of_version_or_a_gap(self):
        previous = replace(REVIEW, commit=OLD)
        p = replace(PR, reviews=(previous,), history=((HEAD, "0.4.9"), (OLD, "0.4.9")))
        self.assertTrue(approved(p, Settings(), "0.4.9"))
        self.assertFalse(approved(p, Settings(), "0.5.0"))
        for history in (
            ((OLD, "0.4.9"),),
            ((HEAD, "0.4.9"), (OLD, "0.4.7")),
            ((HEAD, "0.4.9"), (TAG, "0.5.0"), (OLD, "0.4.9")),
            (),
        ):
            self.assertFalse(approved(replace(p, history=history), Settings(), "0.4.9"))

    def test_all_safety_conditions_and_label_while_waiting(self):
        self.assertEqual(decide(READY).action, "MERGE")
        for state in (
            replace(READY, health="red"),
            replace(READY, interval_ok=False),
            replace(READY, pr=replace(READY.pr, checks_passed=False)),
            replace(READY, pr=replace(READY.pr, mergeable=False)),
        ):
            d = decide(state)
            self.assertEqual((d.action, d.landing), ("NOTHING", True))
        self.assertFalse(decide(replace(DUE, pr=replace(PR, labelled=True))).landing)

    def test_pending_takes_priority_and_only_retries_for_passed_suites(self):
        pending = replace(READY, pending_at=NOW - HOUR, details="Waiting for CI", health="unknown")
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
            ("variables", {}),
            ("reviews", (REVIEW,)),
            ("ci_fast", True),
            ("ref", MAIN),
            ("merge", None),
            ("landing", None),
            ("ask", None),
            ("report", None),
            ("retry_tag", None),
        ):
            setattr(
                self, name, self.stack.enter_context(mock.patch.object(github, name, return_value=result))
            )
        self.tag = self.stack.enter_context(
            mock.patch.object(train, "tag_exists", side_effect=lambda _repo, version: version == "0.4.8")
        )

    def act(self, state=READY):
        train.act(Path("."), MAIN, state, decide(state))

    def test_app_is_used_for_label_and_merge_and_token_is_restored(self):
        tokens = []
        self.merge.side_effect = lambda _: tokens.append(os.environ["GH_TOKEN"])
        self.landing.side_effect = lambda *_: tokens.append(os.environ["GH_TOKEN"])
        self.act()
        self.assertEqual(tokens, ["installation", "installation"])
        self.assertEqual(os.environ["GH_TOKEN"], "read-only")
        self.merge.assert_called_once_with(READY.pr)
        self.landing.assert_called_once_with(28, True)

    def test_label_leaves_on_withdrawal_and_arrives_during_refresh(self):
        self.reviews.return_value = ()
        self.act(replace(DUE, pr=replace(PR, requested=True, labelled=True)))
        self.landing.assert_called_once_with(28, False)
        self.reviews.return_value = (REVIEW,)
        self.act(replace(READY, pr=replace(READY.pr, current=False)))
        self.landing.assert_called_with(28, True)
        self.merge.assert_not_called()

    def test_pause_between_approval_and_merge_and_failures_stop_the_write(self):
        self.variables.side_effect = [{}, {"RELEASE_TRAIN": "paused"}]
        with self.assertRaisesRegex(ValueError, "release settings changed"):
            self.act()
        self.merge.assert_not_called()
        self.variables.side_effect = OSError("unreadable")
        with self.assertRaises(OSError):
            self.act()
        self.merge.assert_not_called()

    def test_freshness_races_stop_writes(self):
        for runner, answer in (
            (self.ref, TAG),
            (self.reviews, ()),
            (self.ci_fast, False),
            (self.pull, pull_json() | {"mergeable": False}),
            (self.pull, pull_json() | {"title": "foreign"}),
            (self.variables, {"RELEASE_APPROVAL": "auto"}),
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

    def test_ask_and_no_op(self):
        self.reviews.return_value = ()
        self.act(DUE)
        self.ask.assert_called_once_with(pull_json(), "0.4.9", "jeswr", decide(DUE).reason)
        self.act(replace(DUE, target=None, pr=None))
        self.report.assert_not_called()
        self.landing.assert_not_called()
        with self.assertRaisesRegex(ValueError, "does not authorize"):
            train.act(Path("."), MAIN, DUE, decide(READY))

    def test_retry_idempotence_and_alert(self):
        pending = replace(DUE, pr=None, pending_at=NOW - 25 * HOUR)
        self.act(pending)
        self.retry_tag.assert_not_called()  # the tag has appeared
        self.report.assert_called_once()
        self.tag.side_effect = None
        self.tag.return_value = False
        self.act(pending)
        self.retry_tag.assert_called_once()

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
        pages = [
            {"total_count": 2, "variables": [{"name": "RELEASE_TRAIN", "value": "paused"}]},
            {"total_count": 2, "variables": [{"name": "RELEASE_APPROVAL", "value": "auto"}]},
        ]
        with mock.patch.object(github.bot_issues, "gh", return_value=json.dumps(pages)) as gh:
            self.assertEqual(github.variables(), {"RELEASE_TRAIN": "paused", "RELEASE_APPROVAL": "auto"})
            gh.assert_called_once_with(
                "api", "--paginate", "--slurp", "repos/sparq-org/sparq/actions/variables?per_page=100"
            )
        for invalid in ([pages[1]], [], {}, [pages[0], pages[0]], [{"total_count": 0, "variables": None}]):
            with (
                mock.patch.object(github.bot_issues, "gh", return_value=json.dumps(invalid)),
                self.assertRaises(ValueError),
            ):
                github.variables()
        with (
            mock.patch.object(github.bot_issues, "gh", return_value="not json"),
            self.assertRaises(ValueError),
        ):
            github.variables()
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
            "submitted_at": REVIEW.submitted.isoformat(),
            "user": {"login": "jeswr"},
            "state": "APPROVED",
            "commit_id": HEAD,
        }
        with mock.patch.object(github, "listing", return_value=[row, {"state": "PENDING"}]) as read:
            self.assertEqual(github.reviews(28), (REVIEW,))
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
            github.merge(READY.pr)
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
            github.merge(READY.pr)

    def test_ask_once_per_version_stays_in_body_on_refresh(self):
        response = {"requested_reviewers": [{"login": "jeswr"}]}
        with mock.patch.object(github.bot_issues, "api", return_value=response) as api:
            github.ask(pull_json(), "0.4.9", "jeswr", "The release is due.")
            api.assert_any_call("pulls/28/requested_reviewers", "POST", reviewers=["jeswr"])
            body = api.call_args.kwargs["body"]
            self.assertIn("The release is due.", body)
            refreshed = pull_json() | {"body": body}
            self.assertTrue(github.requested(refreshed, "0.4.9"))
            self.assertFalse(github.requested(refreshed, "0.5.0"))
            api.reset_mock()
            github.propose(refreshed, "0.4.9")
            api.assert_not_called()
            github.propose(refreshed, "0.5.0")
            self.assertEqual(api.call_args.kwargs["title"], "chore(release): prepare v0.5.0")
            self.assertNotIn("requested-v0.4.9", api.call_args.kwargs["body"])
            api.reset_mock()
            github.ask(pull_json() | response, "0.4.9", "jeswr", "Record outstanding request")
            self.assertEqual(api.call_count, 1)
            self.assertEqual(api.call_args.args, ("pulls/28", "PATCH"))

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
            self.assertEqual(github.health()[0], "unknown")
            with self.assertRaises(ValueError):
                github.health(OLD)
            runs.return_value = [dict(passed, conclusion="failure")]
            with (
                mock.patch.object(train.main_health, "job_summary", return_value={"readable": False}),
                self.assertRaises(ValueError),
            ):
                github.health(HEAD)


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
        self.main = self.commit("fix(core): new source (#45)", **{"crates/engine/src/lib.rs": "new"})
        self.patch = self.repo / "release.patch"
        self.info = branch.Generation(self.main, "0.4.9", int(NOW.timestamp()), 145, 2)
        self.env = {
            "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": self.main,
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

    def evidence(self, info, tree):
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
            reviews=(replace(REVIEW, commit=head),),
            failure="",
            build_evidence=None,
            ci_fast=True,
            health=("passed", ""),
            variables={},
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
            for difference in ({"PREVIOUS": OLD}, {"VERSION": "0.5.0"}, {"EXPECTED": "ASK"}):
                with self.assertRaisesRegex(ValueError, "decision changed"):
                    train.run("merge", env | difference, self.repo)
            calls["variables"].return_value = {"RELEASE_TRAIN": "paused"}
            with self.assertRaisesRegex(ValueError, "decision changed"):
                train.run("merge", env, self.repo)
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
        calls["merge"].assert_not_called()

    def test_foreign_proposal_and_orphan_branch_stop_the_train(self):
        _, head, calls = self.train_pr()
        pr = calls["proposal"].return_value
        now = datetime.now(timezone.utc) + 25 * HOUR
        for fields, reason in (
            ({"user": {"login": "jeswr", "type": "User"}}, "own PR"),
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
        calls = self.mocks(ref="", proposal=None, variables={}, check_app=None, propose=None)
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
        env = self.env | {"GITHUB_SHA": self.main, "EXPECTED": "WAIT_PENDING", "VERSION": ""}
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

    def test_review_survives_regenerated_train_refresh_only(self):
        first, tree, _ = self.stage()
        old = branch.create_commit(self.repo, self.info, tree)
        self.git("restore", "--", *first.files, PIN)
        next_base = self.commit("perf: another merge", **{"js/src/index.ts": "edit"})
        info = replace(self.info, base=next_base, previous=old, run=198, stamp=self.info.stamp + 60)
        plan, new_tree, _ = self.stage(info)
        head = branch.create_commit(self.repo, info, new_tree)
        self.git("restore", "--", *plan.files, PIN)
        with mock.patch.object(github, "build_evidence", side_effect=self.evidence) as proof:
            latest, _, history = train.verified(self.repo, head, next_base, old)
            self.assertEqual(latest, info)
            self.assertEqual(history, ((head, "0.4.9"), (old, "0.4.9")))
            self.assertEqual(proof.call_count, 2)
            pr = replace(PR, head=head, history=history, reviews=(replace(REVIEW, commit=old),))
            self.assertTrue(approved(pr, Settings(), "0.4.9"))
            imposter = self.git("commit-tree", tree, "-p", self.main, "-m", self.info.message())
            forged = replace(info, previous=imposter)
            self.runs[198] = (forged, forged.artifact(new_tree))
            with self.assertRaisesRegex(branch.Foreign, "author"):
                train.verified(self.repo, branch.create_commit(self.repo, forged, new_tree), next_base, old)
            self.runs[198] = (info, info.artifact(new_tree))
            # A canonical author alone cannot substitute an arbitrary tree.
            altered = branch.create_commit(self.repo, info, tree)
            self.runs[198] = (info, info.artifact(tree))
            with self.assertRaises(branch.Foreign):
                train.verified(self.repo, altered, next_base, old)
            with self.assertRaisesRegex(branch.Foreign, "unattested"):
                train.verified(self.repo, head, next_base, old)

    def test_main_build_evidence_binds_pin_predecessor_and_workflow(self):
        info = self.info
        row = {
            "path": ".github/workflows/release-train.yml",
            "event": "schedule",
            "head_repository": {"full_name": "sparq-org/sparq"},
            "head_branch": "main",
            "head_sha": self.main,
        }
        artifact = {"name": info.artifact(TAG), "expired": False}
        with (
            mock.patch.object(github, "read", return_value=row) as read,
            mock.patch.object(github, "listing", return_value=[artifact]) as listing,
        ):
            github.build_evidence(info, TAG)
            listing.assert_called_once_with(
                "actions/runs/145/artifacts?name=" + artifact["name"], "artifacts"
            )
            for edit in (
                {"event": "pull_request"},
                {"head_branch": "release-plz-main"},
                {"path": ".github/workflows/other.yml"},
                {"head_sha": HEAD},
                {"head_repository": {"full_name": "elsewhere/fork"}},
            ):
                read.return_value = row | edit
                with self.assertRaises(branch.Foreign):
                    github.build_evidence(info, TAG)
            read.return_value = row
            for other_info, other_tree in ((replace(info, previous=OLD), TAG), (info, HEAD)):
                with self.assertRaises(branch.Foreign):
                    github.build_evidence(other_info, other_tree)
            for invalid in ([], [artifact, artifact], [artifact | {"expired": True}]):
                listing.return_value = invalid
                with self.assertRaises(branch.Foreign):
                    github.build_evidence(info, TAG)

    def test_propose_rechecks_the_actual_branch_before_writing(self):
        plan, tree, name = self.stage()
        self.git("restore", "--", *plan.files, PIN)
        calls = self.mocks(check_app=None, variables={}, ref="", proposal=None, propose=None, report=None)
        with (
            mock.patch.object(train, "fresh"),
            mock.patch.object(train, "tag_exists", return_value=False),
            mock.patch.object(branch, "push") as push,
        ):
            train.propose(self.repo, self.info, self.patch, name)
            push.assert_called_once_with(self.repo, branch.create_commit(self.repo, self.info, tree), "")
            calls["propose"].assert_called_once_with(None, "0.4.9")
            push.reset_mock()
            calls["ref"].return_value = self.main  # ordinary commit on the proposal branch
            with self.assertRaises(branch.Foreign):
                train.propose(self.repo, self.info, self.patch, name)
            self.assertIn("Refusing to overwrite", calls["report"].call_args.args[0])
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
        remote = self.mocks(ref="", failure="", proposal=None)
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
        with self.assertRaisesRegex(ValueError, "main advanced"):
            train.observe(self.repo, later, Settings())
        with self.assertRaisesRegex(ValueError, "changed since checkout"):
            train.tag_exists(self.repo, "0.4.8")

    def test_entry_point_summary_dry_run_and_wrong_ref(self):
        env = self.env | {
            "DRY_RUN": "true",
            "GITHUB_OUTPUT": str(self.repo / "outputs"),
            "GITHUB_STEP_SUMMARY": str(self.repo / "summary"),
        }
        with (
            mock.patch.dict(os.environ, env),
            mock.patch.object(train, "ROOT", self.repo),
            mock.patch.object(train, "observe", return_value=(READY, HEAD)),
            mock.patch.object(train, "act") as write,
            redirect_stdout(io.StringIO()),
            redirect_stderr(io.StringIO()),
        ):
            self.assertEqual(train.main(["decide"]), 0)
            self.assertIn("MERGE", (self.repo / "summary").read_text())
            self.assertIn("dry_run=true\nact=true", (self.repo / "outputs").read_text())
            for job in ("merge", "propose"):
                self.assertEqual(train.main([job]), 1)
            with mock.patch.dict(os.environ, GITHUB_EVENT_NAME="pull_request"):
                self.assertEqual(train.main(["decide"]), 1)
            with mock.patch.dict(os.environ, GITHUB_REF="refs/heads/not-main"):
                self.assertEqual(train.main(["decide"]), 1)
            with mock.patch.dict(os.environ, GITHUB_SHA=OLD):
                self.assertEqual(train.main(["decide"]), 1)
            write.assert_not_called()


if __name__ == "__main__":
    unittest.main()
