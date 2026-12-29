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
from datetime import datetime, timezone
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
ADVANCED = "main advanced, the next run continues"
ROOT = Path(__file__).resolve().parents[1]


@dataclass(frozen=True)
class Settings:
    train: str = ""
    approval: str = ""
    maintainer: str = "jeswr"

    @classmethod
    def read(cls, values: dict):
        for key in ("RELEASE_TRAIN", "RELEASE_MAINTAINER", "RELEASE_APPROVAL"):
            if not isinstance(values.get(key, ""), str):
                raise TypeError(f"unreadable {key}")
        login = values.get("RELEASE_MAINTAINER") or "jeswr"
        if not re.fullmatch(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,37}[A-Za-z0-9])?", login):
            raise ValueError("invalid RELEASE_MAINTAINER")
        return cls(values.get("RELEASE_TRAIN", ""), values.get("RELEASE_APPROVAL", ""), login)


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
    requested: bool
    labelled: bool
    reviews: tuple[github.Review, ...] | None
    # Newest first. Every entry is an individually regenerated train commit.
    history: tuple[tuple[str, str], ...]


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


def approved(pr: Pull, settings: Settings, version: str) -> bool:
    if (
        pr.reviews is None
        or pr.version != version
        or not pr.history
        or pr.history[0] != (pr.head, version)
        or pr.author != branch.APP
    ):
        return False
    if settings.approval == "auto":
        return True
    review = github.latest_review(pr.reviews, settings.maintainer)
    if not review or review.state != "APPROVED":
        return False
    for head, generated_version in pr.history:
        if generated_version != version:
            return False
        if head == review.commit:
            return True
    return False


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
    if not pr:
        return Decision("REFRESH", f"Prepare v{state.target} from main.")
    if pr.author.casefold() == config.maintainer.casefold():
        return Decision("NOTHING", "The maintainer cannot approve their own PR.")
    if pr.author != branch.APP or not pr.history or pr.history[0] != (pr.head, pr.version):
        return Decision("NOTHING", "No verified App proposal at the exact head.")
    if pr.reviews is None or state.last_tag_at is None:
        return Decision("NOTHING", "Cannot read the reviews or release date.")
    slot = state.now - state.last_tag_at >= INTERVAL
    approved_head = approved(pr, config, pr.version)
    ready = approved_head and not paused and (slot or config.approval != "auto")
    if not pr.current or pr.version != state.target:
        if ready or state.immediate or state.now - pr.generated_at >= INTERVAL:
            return Decision(
                "REFRESH",
                "Regenerate the proposal on current main.",
                landing=ready and pr.version == state.target,
            )
        if not paused:
            return Decision("NOTHING", "Accumulating changes until the next daily refresh.")
    if paused:
        return Decision("PAUSED", "The release train configuration holds the scheduled release.")
    if not slot:
        return Decision("NOTHING", "Waiting for the daily release interval.", landing=ready)
    if state.health != main_health.PASSED:
        return Decision("NOTHING", f"Waiting for green main. {state.details}", landing=ready)
    if not pr.checks_passed:
        return Decision("NOTHING", "Waiting for ci-fast on the exact PR head.", landing=ready)
    if not approved_head:
        if pr.requested:
            return Decision("NOTHING", f"Waiting for the requested review of v{state.target}.")
        window = "An immediate release was requested" if state.immediate else "The daily release is due"
        return Decision("ASK", f"{window}. Main and ci-fast are green for v{state.target}.")
    if not pr.mergeable:
        return Decision("NOTHING", "Waiting for GitHub to confirm a conflict-free merge.", landing=True)
    if not state.interval_ok:
        return Decision("NOTHING", "The 24-hour release interval guard has not passed.", landing=True)
    return Decision("MERGE", "Approval, regenerated content, checks and cadence verified.", landing=True)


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


def verified(repo, head, main, reviewed=""):
    history = []
    cursor = head
    while cursor:
        read_commit(repo, cursor)
        generation = branch.generation(repo, cursor)
        if history and generation.version != history[0][1]:
            break  # a review of an earlier version cannot carry over
        if prepare.git(repo, "merge-base", generation.base, main) != generation.base:
            raise branch.Foreign("release branch is not based on main")
        tree = prepare.git(repo, "rev-parse", cursor + "^{tree}")
        github.build_evidence(repo, generation, tree)
        plan = prepare.prepare(repo, generation.base, generation.version, generation.when.date())
        branch.verify_tree(repo, plan, tree)
        if not history:
            latest, original = generation, plan
        history.append((cursor, generation.version))
        if not reviewed or cursor == reviewed:
            break
        cursor = generation.previous
        github.require(cursor not in {h for h, _ in history}, "cyclic release history")
    return latest, original, tuple(history)


def inspect_pr(repo, pr, head, main, plan, settings):
    number = pr["number"]
    author = pr["user"]["login"]
    if author.casefold() == settings.maintainer.casefold():
        raise branch.Foreign("The maintainer cannot approve their own PR. Refusing to overwrite it.")
    if author != branch.APP or pr["user"]["type"] != "Bot":
        raise branch.Foreign("Release PR was not opened by the orchestrator App.")
    reviews = github.reviews(number)
    review = github.latest_review(reviews, settings.maintainer)
    reviewed = review.commit if review and review.state == "APPROVED" else ""
    info, original, history = verified(repo, head, main, reviewed)
    if pr["title"] != branch.title(info.version):
        raise branch.Foreign("Unexpected version PR title.")
    current = branch.current(repo, head, original, main, plan)
    return Pull(
        number,
        head,
        info.version,
        info.when,
        author,
        current,
        current and settings.train in ("", "on") and github.ci_fast(number, head),
        pr["mergeable"] is True,
        github.requested(pr, info.version),
        any(x["name"] == github.LABEL for x in pr["labels"]),
        reviews,
        history,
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
    # Avoid a fan-out over every suite on ticks that cannot ask or merge.
    health, note = main_health.UNKNOWN, ""
    if (
        proposal
        and proposal.current
        and proposal.version == target
        and settings.train in ("", "on")
        and now - last >= INTERVAL
    ):
        health, note = github.health()
    ok = False
    if (
        proposal
        and proposal.current
        and proposal.mergeable
        and proposal.checks_passed
        and health == main_health.PASSED
        and settings.train in ("", "on")
        and approved(proposal, settings, target)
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
    """The checked-in switch no longer permits the proposed action."""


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
    if decision.action not in ("ASK", "MERGE") and pr.labelled == decision.landing:
        return
    github.require(tag_exists(repo, state.current), "another version is pending")
    current = github.pull(pr.number, pr.head)
    github.require(
        current["user"]["login"] == branch.APP
        and current["user"]["type"] == "Bot"
        and current["title"] == branch.title(pr.version),
        "PR identity changed",
    )
    github.require(github.reviews(pr.number) == pr.reviews, "reviews changed before write")
    if decision.action in ("ASK", "MERGE") and not label_only:
        github.require(github.ci_fast(pr.number, pr.head), "ci-fast changed before write")
        github.require(not tag_exists(repo, state.target), "target tag appeared")
        if decision.action == "MERGE":
            github.require(current["mergeable"] is True, "no longer mergeable")
        else:
            github.require(not github.requested(current, pr.version), "already requested")
    if pr.labelled != decision.landing:
        if decision.landing and (label_only or decision.action != "MERGE"):
            # The queue hold belongs to the approved PR and version. Take its
            # own short snapshot after regeneration. Never use it for a merge.
            main = live_main(repo, main)
            if workspace_version(repo, main) != state.current:
                raise Advanced
        fresh(repo, main, require_enabled=decision.landing)
        with github.app_token():
            github.landing(pr.number, decision.landing)
    if label_only or decision.action not in ("ASK", "MERGE"):
        return
    github.require(tag_exists(repo, state.current), "another version is pending")
    fresh(repo, main, require_enabled=True)
    with github.app_token():
        if decision.action == "ASK":
            github.ask(current, state.target, state.settings.maintainer, decision.reason)
        else:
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
    if not branch.current(repo, commit, plan, main):
        raise Advanced
    head = github.ref(f"heads/{branch.BRANCH}")
    pr = github.proposal(head)
    if head:
        try:
            verified(repo, head, info.base)
            if pr and pr["user"]["login"] != branch.APP:
                raise branch.Foreign("the PR author is not the release App")
        except branch.Foreign as error:
            fresh(repo, main)
            github.report(f"Refusing to overwrite {branch.BRANCH} ({head}). {error}")
            raise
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


def record(env, main, state, previous, decision):
    line = f"{decision.action} — {decision.reason}"
    print(line)
    with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as stream:
        print("### Release train", bot_issues_summary(line), sep="\n\n", file=stream)
    act_needed = (
        decision.retry_tag
        or decision.issue
        or decision.action in ("ASK", "MERGE")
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
    except Held:
        print("PAUSED — The release train configuration holds the scheduled release.")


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
        if tip() != main:
            attempt = int(env.get("DECISION_ATTEMPT", "1"))
            if attempt < ATTEMPTS:
                return restart(repo, attempt + 1)
            # A busy queue must not prevent its own hold. Only an independently
            # rechecked approval can request the label on a WAIT tick.
            decision = Decision(
                "WAIT",
                f"main advanced during {ATTEMPTS} attempts. The next run continues.",
                landing=decision.landing,
            )
        record(env, main, state, previous, decision)
        return

    same_pr = previous == env["PREVIOUS"] and (state.target or "") == env["VERSION"]
    if same_pr and decision.action == env["EXPECTED"]:
        print(f"{decision.action} — {decision.reason}")
        act(repo, main, state, decision)
    elif main != base or env["EXPECTED"] == "WAIT":
        # No stale action may run. If e.g. MERGE became REFRESH during
        # runner wait, reserve the queue now for the same approved version.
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
