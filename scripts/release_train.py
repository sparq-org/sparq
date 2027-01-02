#!/usr/bin/env python3
"""Decide and carry out one step of the daily release train from main.

Only the workflow's propose and merge jobs can write. Decisions and builds
are safe to exercise on a manual dry run. All times are UTC.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from dataclasses import dataclass, replace
from datetime import datetime, timedelta, timezone
from pathlib import Path

import tomllib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import main_health
import release_prepare as prepare
from lib import release_branch as branch
from lib import release_github as github
from lib.release_files import guard

INTERVAL = guard.MIN_RELEASE_INTERVAL
CONTROL = "ci/release-train.toml"
ATTEMPTS = 3
FOLLOW = timedelta(hours=12)  # then the ordinary schedule takes over
PATIENCE = timedelta(hours=6)  # for an unfinished suite on main, and for one attempt to land
ADVANCED = "main advanced, the next run continues"
VETO = "The release maintainer requested changes on this PR. The scheduled release is on hold."
ROOT = Path(__file__).resolve().parents[1]


@dataclass(frozen=True)
class Settings:
    train: str = ""
    maintainer: str = "jeswr"

    @classmethod
    def read(cls, values: dict):
        for key in ("RELEASE_TRAIN", "RELEASE_MAINTAINER"):
            if not isinstance(values.get(key, ""), str):
                raise TypeError(f"unreadable {key}")
        login = values.get("RELEASE_MAINTAINER") or "jeswr"
        if not re.fullmatch(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,37}[A-Za-z0-9])?", login):
            raise ValueError("invalid RELEASE_MAINTAINER")
        return cls(values.get("RELEASE_TRAIN", ""), login)


def enabled(repo, main):
    """The only permissive file is a regular TOML blob with exactly state = "on"."""
    try:
        entry = prepare.git(repo, "ls-tree", main, "--", CONTROL)
        if not entry.startswith("100644 blob "):
            return False
        return tomllib.loads(prepare.git(repo, "show", f"{main}:{CONTROL}")) == {"state": "on"}
    except (ValueError, OSError, subprocess.CalledProcessError):
        return False


def settings_at(repo, main, env):
    settings = Settings.read(env)
    return settings if enabled(repo, main) else replace(settings, train="paused")


@dataclass(frozen=True)
class Pull:
    number: int
    head: str
    version: str
    generated_at: datetime
    author: str
    current: bool
    checks_passed: bool
    mergeable: bool
    labelled: bool
    reviews: tuple[github.Review, ...] | None
    # The regenerated train commit must match both the observed head and version.
    history: tuple[tuple[str, str], ...]
    checks_failed: bool = False


@dataclass(frozen=True)
class State:
    now: datetime
    current: str
    settings: Settings | None
    last_tag_at: datetime | None = None
    pending_at: datetime | None = None
    target: str | None = None
    pr: Pull | None = None
    health: str = main_health.UNKNOWN
    details: str = ""
    interval_ok: bool = False
    immediate: bool = False
    tagging: bool = False
    foreign: str = ""
    failed_run: str = ""


@dataclass(frozen=True)
class Decision:
    action: str
    reason: str
    landing: bool = False
    retry_tag: bool = False
    issue: str = ""


def ongoing(state: State) -> bool:
    """Was the version PR prepared a short time ago?"""
    return state.pr is not None and state.now - state.pr.generated_at < PATIENCE


def ready(state: State) -> bool:
    """May a due release start, or go on, from this main?

    It starts on a green main. Merges go on meanwhile, so suites that start again after that do
    not stop it, and after PATIENCE they cannot keep it from starting. Each of them must have
    passed the last time. Every suite has to pass on the version commit in any case.
    """
    if state.health == main_health.PASSED:
        return True
    late = state.last_tag_at is not None and state.now - state.last_tag_at >= INTERVAL + PATIENCE
    return state.health == github.RUNNING and (late or ongoing(state))


def decide(state: State) -> Decision:
    """Pure policy. Unknown inputs never authorize a side effect."""
    if state.settings is None:
        return Decision("PAUSED", "Unreadable repository configuration holds the scheduled release.")
    if state.pending_at is not None:
        reason = f"v{state.current} is untagged. {state.details}"
        retry = state.health == main_health.PASSED and not state.tagging
        if retry:
            reason += " All suites passed at the version commit. Start the guarded tag job."
        elif state.tagging:
            reason += " The tag job is running."
        alert = state.health == main_health.RED or state.now - state.pending_at >= INTERVAL
        return Decision("WAIT_PENDING", reason, retry_tag=retry, issue=reason if alert else "")
    if state.failed_run:
        return Decision("WAIT_PENDING", state.failed_run, issue=state.failed_run)
    if not state.target:
        return Decision("NOTHING", "Nothing releasable since the last tag.")
    if state.foreign:
        return Decision("WAIT_PENDING", state.foreign, issue=state.foreign)
    config, pr = state.settings, state.pr
    paused = config.train not in ("", "on")
    slot = state.last_tag_at is not None and state.now - state.last_tag_at >= INTERVAL
    if not pr:
        if state.immediate or slot and not paused and ready(state):
            return Decision("REFRESH", f"Prepare v{state.target} from main.")
        if paused:
            return Decision("PAUSED", "The release train configuration holds the scheduled release.")
        if not slot:
            return Decision("NOTHING", "Waiting for the daily release interval.")
        return Decision("NOTHING", f"Waiting for green main. {state.details}")
    if pr.author != branch.APP or not pr.history or pr.history[0] != (pr.head, pr.version):
        return Decision("NOTHING", "No verified App proposal at the exact head.")
    if pr.reviews is None or state.last_tag_at is None:
        return Decision("NOTHING", "Cannot read the reviews or release date.")
    veto = github.vetoed(pr.reviews, config.maintainer)
    stale = not pr.current or pr.version != state.target
    # A main that cannot release must not make its own fix wait behind the queue label.
    due = slot and not paused and not veto and ready(state)
    if stale and (due or state.immediate):
        # The PR was overtaken once. Hold the queue, or a busy main overtakes every refresh.
        return Decision(
            "REFRESH",
            "Regenerate the proposal on current main." + (f" {VETO}" if veto else ""),
            landing=due and pr.version == state.target,
        )
    if veto:
        return Decision("NOTHING", VETO)
    if paused:
        return Decision("PAUSED", "The release train configuration holds the scheduled release.")
    if not slot:
        return Decision("NOTHING", "Waiting for the daily release interval.")
    if not ready(state):
        return Decision("NOTHING", f"Waiting for green main. {state.details}")
    if pr.checks_failed:
        reason = f"ci-fast failed on the version PR #{pr.number}. Fix main, then the train refreshes the PR."
        return Decision("NOTHING", reason, issue=reason)
    # Waiting alone never starts a hold. One from a refresh stays until the PR lands.
    hold = pr.labelled and ongoing(state)
    if not pr.checks_passed:
        return Decision("NOTHING", "Waiting for ci-fast on the exact PR head.", landing=hold)
    if not pr.mergeable:
        return Decision("NOTHING", "Waiting for GitHub to confirm a conflict-free merge.", landing=hold)
    if not state.interval_ok:
        return Decision("NOTHING", "The 24-hour release interval guard has not passed.", landing=hold)
    return Decision("MERGE", "Regenerated content, checks and cadence verified.", landing=True)


def again(state: State, decision: Decision) -> bool:
    """Whether to look again within minutes, because a release is on its way."""
    if state.settings is None:
        return False
    if state.pending_at is not None:
        return state.now - state.pending_at < FOLLOW
    pr, last = state.pr, state.last_tag_at
    if (
        state.settings.train not in ("", "on")
        or not state.target
        or state.failed_run
        or state.foreign
        or state.health == main_health.RED
        or last is None
        or state.now - last < INTERVAL
    ):
        return False
    if decision.action in ("REFRESH", "MERGE"):
        return True
    if pr and (pr.checks_failed or pr.reviews is None or github.vetoed(pr.reviews, state.settings.maintainer)):
        return False
    return state.now - max(last + INTERVAL, pr.generated_at if pr else last) < FOLLOW


def local_ref(repo, name):
    refs = prepare.git(repo, "for-each-ref", "--format=%(refname) %(objectname)", "refs/" + name)
    return dict(line.split() for line in refs.splitlines()).get("refs/" + name, "")


def tag_exists(repo, version):
    name = f"tags/v{version}"
    remote = github.ref(name)
    github.require(local_ref(repo, name) == remote, f"{name} changed since checkout")
    return bool(remote)


def interval(repo, plan, now, fetch=None):
    """Enforce on the proposed manifests. Main's own tagged version would be a no-op."""
    with prepare.snapshot(repo, plan.base) as root:
        for path, content in plan.files.items():
            if path.endswith("Cargo.toml"):
                (root / path).write_bytes(content)
        records = []
        status = guard.run(
            root,
            dry_run=False,
            now=now,
            fetch=fetch or guard._http_get_json,
            git_runner=lambda _, args: guard._run_git(repo, args),
            log=records.append,
        )
    if status and not any("REFUSING to publish for another" in line for line in records):
        raise ValueError(f"release interval indeterminate: {records[-1]}")
    return status == 0


def read_commit(repo, sha):
    # Force-updated heads may no longer have a local branch. Fetch only the
    # object, never check it out or run a script from it.
    if subprocess.run(
        ["git", "-C", str(repo), "cat-file", "-e", sha + "^{commit}"], stderr=subprocess.DEVNULL, check=False
    ).returncode:
        subprocess.run(
            [
                "git",
                "-C",
                str(repo),
                "-c",
                "credential.helper=!gh auth git-credential",
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "origin",
                sha,
            ],
            check=True,
        )


def verified(repo, head, main):
    read_commit(repo, head)
    info = branch.generation(repo, head)
    if prepare.git(repo, "merge-base", info.base, main) != info.base:
        raise branch.Foreign("release branch is not based on main")
    tree = prepare.git(repo, "rev-parse", head + "^{tree}")
    github.build_evidence(repo, info, tree)
    plan = prepare.prepare(repo, info.base, info.version, info.when.date())
    branch.verify_tree(repo, plan, tree)
    return info, plan, ((head, info.version),)


def inspect_pr(repo, pr, head, main, plan, settings):
    number = pr["number"]
    author = pr["user"]["login"]
    if author != branch.APP or pr["user"]["type"] != "Bot":
        raise branch.Foreign("Release PR was not opened by the orchestrator App.")
    reviews = github.reviews(number)
    info, original, history = verified(repo, head, main)
    if pr["title"] != branch.title(info.version):
        raise branch.Foreign("Unexpected version PR title.")
    current = branch.current(repo, head, original, main, plan)
    wanted = current and settings.train in ("", "on")
    passed = wanted and github.ci_fast(number, head)
    return Pull(
        number,
        head,
        info.version,
        info.when,
        author,
        current,
        passed,
        pr["mergeable"] is True,
        any(x["name"] == github.LABEL for x in pr["labels"]),
        reviews,
        history,
        checks_failed=wanted and not passed and github.ci_fast_failed(number, head),
    )


def workspace_version(repo, main):
    return tomllib.loads(prepare.git(repo, "show", f"{main}:Cargo.toml"))["workspace"]["package"]["version"]


def observe(repo, now, settings, version=None, immediate=False, *, main=None):
    """Read a snapshot. Distinguish an absent object from an indeterminate read."""
    main = main or prepare.git(repo, "rev-parse", "HEAD")
    current = workspace_version(repo, main)
    prepare.semver(current)
    if not tag_exists(repo, current):
        commit = prepare.git(repo, "log", "-1", "--format=%H", '-G^version = "', main, "--", "Cargo.toml")
        github.require(branch.SHA.fullmatch(commit), "cannot identify the version commit")
        since = datetime.fromisoformat(prepare.git(repo, "show", "-s", "--format=%cI", commit))
        health, note = github.health(commit)
        return State(
            now,
            current,
            settings,
            pending_at=since,
            health=health,
            details=f"Version commit {commit}. {note}",
            tagging=github.tagging(),
        ), ""
    tag = f"v{current}"
    tagged = prepare.git(repo, "rev-parse", f"refs/tags/{tag}^{{commit}}")
    github.require(prepare.git(repo, "merge-base", tagged, main) == tagged, "tag is not on main")
    failure = github.failure(tag, tagged)
    if failure:
        return State(now, current, settings, failed_run=failure), ""
    try:
        plan = prepare.prepare(repo, main, version, now.date())
    except prepare.NoChanges:
        return State(now, current, settings), ""
    github.require(plan.tag == tag, "workspace and last release tag disagree")
    tag_time = prepare.git(repo, "for-each-ref", "--format=%(creatordate:iso-strict)", f"refs/tags/{tag}")
    last = datetime.fromisoformat(tag_time)
    github.require(last <= now, "last tag is in the future")
    head = github.ref(f"heads/{branch.BRANCH}")
    pr = github.proposal(head)
    proposal = None
    try:
        if pr:
            proposal = inspect_pr(repo, pr, head, main, plan, settings)
        elif head:
            # A merged branch can survive GitHub's branch cleanup, or the
            # previous run can have stopped after the push and before PR creation.
            verified(repo, head, main)
    except branch.Foreign as error:
        return State(
            now,
            current,
            settings,
            target=plan.version,
            foreign=f"Stopped at {branch.BRANCH} ({head}). {error}",
        ), head
    target = plan.version
    if proposal and version is None and prepare.semver(proposal.version) > prepare.semver(target):
        target = proposal.version  # retain an explicit override on subsequent scheduled ticks
    github.require(not tag_exists(repo, target), "proposed version is already tagged")
    # Avoid a fan-out over every suite while no release is due.
    health, note = main_health.UNKNOWN, ""
    ok = False
    if (
        settings.train in ("", "on")
        and now - last >= INTERVAL
        and (
            proposal is None
            or proposal.reviews is not None
            and not github.vetoed(proposal.reviews, settings.maintainer)
        )
    ):
        health, note = github.health()
        if (
            proposal
            and proposal.version == target
            and proposal.current
            and proposal.mergeable
            and proposal.checks_passed
            and health in (main_health.PASSED, github.RUNNING)
        ):
            if target != plan.version:
                plan = prepare.prepare(repo, main, target, now.date())
            ok = interval(repo, plan, now)
    return State(
        now,
        current,
        settings,
        last_tag_at=last,
        target=target,
        pr=proposal,
        health=health,
        details=note,
        interval_ok=ok,
        immediate=immediate,
    ), head


class Advanced(Exception):
    """A normal race with a merge on main, before a write."""


class Held(ValueError):
    """A live control or maintainer review holds the release."""


def tip():
    sha = github.ref("heads/main")
    github.require(branch.SHA.fullmatch(sha), "missing main branch")
    return sha


def live_main(repo, base):
    main = tip()
    if main != base:
        read_commit(repo, main)
        if not branch.ancestor(repo, base, main):
            raise Advanced
    return main


def fresh(repo, main, *, require_enabled=False):
    # Read the file from the exact live ref, never the writer's older checkout.
    on = enabled(repo, main)
    if tip() != main:
        raise Advanced
    if require_enabled and not on:
        raise Held("release settings changed")


def act(repo, main, state, decision, *, label_only=False):
    """Apply only a re-observed decision. The merge API compares the exact head again."""
    pr = state.pr
    github.require(decision == decide(state), "state does not authorize the requested action")
    if label_only and not (decision.landing and pr and not pr.labelled):
        return
    if decision.issue:
        fresh(repo, main)
        github.report(decision.issue)
    if decision.retry_tag and not tag_exists(repo, state.current):
        fresh(repo, main)
        github.retry_tag()
    if not pr:
        return
    if decision.action != "MERGE" and pr.labelled == decision.landing:
        return
    github.require(tag_exists(repo, state.current), "another version is pending")
    current = github.pull(pr.number, pr.head)
    github.require(
        current["user"]["login"] == branch.APP
        and current["user"]["type"] == "Bot"
        and current["title"] == branch.title(pr.version),
        "PR identity changed",
    )
    github.require(pr.reviews is not None, "unreadable reviews")
    merging = decision.action == "MERGE" and not label_only
    if merging:
        github.require(github.ci_fast(pr.number, pr.head), "ci-fast changed before write")
        github.require(not tag_exists(repo, state.target), "target tag appeared")
        github.require(current["mergeable"] is True, "no longer mergeable")
    if pr.labelled != decision.landing:
        if decision.landing and not merging:
            # A queue hold can follow main briefly. Never use this snapshot for a merge.
            main = live_main(repo, main)
            if workspace_version(repo, main) != state.current:
                raise Advanced
        veto = github.vetoed(github.reviews(pr.number), state.settings.maintainer)
        if veto and decision.landing:
            raise Held(VETO)
        fresh(repo, main, require_enabled=decision.landing)
        with github.app_token():
            github.landing(pr.number, decision.landing)
    if not merging:
        return
    github.require(tag_exists(repo, state.current), "another version is pending")
    # A change request can arrive while the queue label is being applied.
    if github.vetoed(github.reviews(pr.number), state.settings.maintainer):
        fresh(repo, main)
        with github.app_token():
            github.landing(pr.number, False)
        raise Held(VETO)
    fresh(repo, main, require_enabled=True)
    with github.app_token():
        github.merge(pr)


def propose(repo, info, patch, artifact):
    """Reconstruct the patch independently and recheck the lease immediately before push."""
    github.require(prepare.git(repo, "rev-parse", "HEAD") == info.base, "wrong build base")
    plan = prepare.prepare(repo, info.base, info.version, info.when.date())
    tree = branch.apply_patch(repo, plan, patch)
    github.require(info.artifact(tree) == artifact, "downloaded patch does not match this build")
    github.check_app()
    main = live_main(repo, info.base)
    commit = branch.create_commit(repo, info, tree)
    head = github.ref(f"heads/{branch.BRANCH}")
    pr = github.proposal(head)
    # The queue keeps merging while the first PR for a version is built. So open it even if main moved.
    # It cannot land before a refresh, and only an open PR can hold the queue for that.
    opened = pr and pr["title"] == branch.title(info.version)
    if opened and not branch.current(repo, commit, plan, main):
        raise Advanced
    if head:
        # The decision job detects foreign proposals. Only the merge job files issues.
        verified(repo, head, info.base)
        if pr and pr["user"]["login"] != branch.APP:
            raise branch.Foreign("the PR author is not the release App")
    github.require(head == info.previous, "release branch changed during the build")
    github.require(tag_exists(repo, plan.current), "another version is pending")
    github.require(not tag_exists(repo, plan.version), "target tag appeared")
    fresh(repo, main)
    with github.app_token():
        branch.push(repo, commit, head)
        github.propose(pr, info.version)


def output(**values):
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
        for key, value in values.items():
            github.require("\n" not in str(value) and "\r" not in str(value), "invalid job output")
            print(f"{key}={value}", file=stream)


def restart(repo, attempt):
    """Reload scripts as well as data, only in the read-only decision job."""
    print(f"main advanced, retrying decision ({attempt}/{ATTEMPTS})", flush=True)
    prepare.git(
        repo,
        "-c",
        "credential.helper=!gh auth git-credential",
        "fetch",
        "--tags",
        "origin",
        "refs/heads/main",
    )
    prepare.git(repo, "checkout", "--detach", "FETCH_HEAD")
    os.execve(
        sys.executable,
        [sys.executable, str(repo / "scripts/release_train.py"), "decide"],
        os.environ | {"DECISION_ATTEMPT": str(attempt)},
    )


def record(env, main, state, previous, decision, follow):
    line = f"{decision.action} — {decision.reason}"
    print(line)
    with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as stream:
        print("### Release train", bot_issues_summary(line), sep="\n\n", file=stream)
    act_needed = (
        decision.retry_tag
        or decision.issue
        or decision.action == "MERGE"
        or (
            state.pr
            and state.pr.labelled != decision.landing
            and (decision.action != "WAIT" or decision.landing)
        )
    )
    output(
        action=decision.action,
        version=state.target or "",
        stamp=int(state.now.timestamp()),
        previous=previous,
        base=main,
        dry_run=env["DRY_RUN"],
        act=str(bool(act_needed)).lower(),
        again=str(follow).lower(),
    )


def run(job, env, repo):
    github.require(job in ("decide", "patch", "propose", "merge"), "unknown job")
    github.require(
        env["GITHUB_REPOSITORY"] == github.REPO
        and env["GITHUB_REF"] == "refs/heads/main"
        and env["GITHUB_EVENT_NAME"] in ("schedule", "workflow_dispatch"),
        "the release train runs only from main",
    )
    base = prepare.git(repo, "rev-parse", "HEAD")
    if job == "decide":
        github.require(
            branch.ancestor(repo, env["GITHUB_SHA"], base), "checkout does not descend from the event"
        )
    else:
        github.require(base == env["BASE"], "checkout is not the decision commit")
    if job in ("merge", "propose"):
        github.require(env["DRY_RUN"] == "false", "no writes on dry runs")
    try:
        execute(job, env, repo, base)
    except Advanced:
        print(f"WAIT — {ADVANCED}")
    except Held as error:
        print(f"PAUSED — {error}")


def execute(job, env, repo, base):
    if job in ("patch", "propose"):
        info = branch.Generation(
            base,
            env["VERSION"],
            int(env["STAMP"]),
            int(env["GITHUB_RUN_ID"]),
            int(env["BUILD_ATTEMPT"]),
            env["PREVIOUS"],
        )
        patch = Path(env["RUNNER_TEMP"]) / "release.patch"
        if job == "patch":
            output(artifact=branch.patch_for_build(repo, info, patch), attempt=info.attempt)
        else:
            Settings.read(env)
            propose(repo, info, patch, env["ARTIFACT"])
        return

    main = base
    if job == "merge":
        if env["EXPECTED"] != "WAIT_PENDING":
            github.check_app()
        main = live_main(repo, base)
        if main != base and workspace_version(repo, main) != workspace_version(repo, base):
            raise Advanced
    state, previous = observe(
        repo,
        datetime.now(timezone.utc),
        settings_at(repo, main, env),
        env["OVERRIDE"] or None,
        env["IMMEDIATE"] == "true",
        main=main,
    )
    decision = decide(state)
    if job == "decide":
        follow = again(state, decision)
        if tip() != main:
            attempt = int(env.get("DECISION_ATTEMPT", "1"))
            if attempt < ATTEMPTS:
                return restart(repo, attempt + 1)
            # A busy queue must not prevent its own hold. Only an independently
            # rechecked due release can get the label on a WAIT tick.
            decision = Decision(
                "WAIT",
                f"main advanced during {ATTEMPTS} attempts. The next run continues.",
                landing=decision.landing,
            )
        record(env, main, state, previous, decision, follow)
        return

    same_pr = previous == env["PREVIOUS"] and (state.target or "") == env["VERSION"]
    # If a veto arrived while the writer waited, release any existing queue hold.
    held = (
        env["EXPECTED"] == "MERGE"
        and state.pr
        and state.pr.reviews is not None
        and github.vetoed(state.pr.reviews, state.settings.maintainer)
    )
    if same_pr and (decision.action == env["EXPECTED"] or held):
        print(f"{decision.action} — {decision.reason}")
        act(repo, main, state, decision)
    elif main != base or env["EXPECTED"] == "WAIT":
        # No stale action may run. If e.g. MERGE became REFRESH during
        # runner wait, reserve the queue now for the same due version.
        if same_pr and env["EXPECTED"] != "WAIT_PENDING":
            act(repo, main, state, decision, label_only=True)
        raise Advanced
    elif tip() != main:
        raise Advanced
    else:
        raise ValueError("decision changed since the snapshot")


def bot_issues_summary(text):
    return github.bot_issues.fence(text)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("job", choices=("decide", "patch", "propose", "merge"))
    args = parser.parse_args(argv)
    try:
        run(args.job, os.environ, ROOT)
    except (
        ValueError,
        KeyError,
        TypeError,
        OSError,
        subprocess.CalledProcessError,
        main_health.Unreadable,
        main_health.TagUnreadable,
        guard.GuardRefusal,
    ) as error:
        if args.job == "decide" and os.environ.get("GITHUB_STEP_SUMMARY"):
            with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as stream:
                print(
                    "### Release train stopped before writing",
                    bot_issues_summary(str(error)),
                    sep="\n\n",
                    file=stream,
                )
        print(f"Release train stopped: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
