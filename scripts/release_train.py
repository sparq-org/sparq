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
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import main_health
import release_prepare as prepare
from lib import release_branch as branch
from lib import release_github as github
from lib.release_files import guard

INTERVAL = guard.MIN_RELEASE_INTERVAL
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
        return Decision("PAUSED", "RELEASE_TRAIN holds the scheduled release.")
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
        github.build_evidence(generation, tree)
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
    changed = prepare.git(repo, "diff", "--no-renames", "--name-only", "-z", info.base, main, "--")
    # A dependency update or a non-conventional commit can change the shipped
    # bytes without changing a single bullet in the generated changelog.
    current = (
        original.changes == plan.changes
        and original.current == plan.current
        and original.fingerprints == plan.fingerprints
        and (info.base == main or all(plan.fingerprints.values()))
        and not any(branch.refresh_input(path) for path in changed.split("\0") if path)
    )
    return Pull(
        number,
        head,
        info.version,
        info.when,
        author,
        current,
        github.ci_fast(number, head),
        pr["mergeable"] is True,
        github.requested(pr, info.version),
        any(x["name"] == github.LABEL for x in pr["labels"]),
        reviews,
        history,
    )


def observe(repo, now, settings, version=None, immediate=False):
    """Read a snapshot. Distinguish an absent object from an indeterminate read."""
    main = prepare.git(repo, "rev-parse", "HEAD")
    github.require(github.ref("heads/main") == main, "main advanced since checkout")
    current = main_health.workspace_version(repo)
    prepare.semver(current)
    if not tag_exists(repo, current):
        commit = prepare.git(repo, "log", "-1", "--format=%H", '-G^version = "', "--", "Cargo.toml")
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
    health, note = github.health() if proposal else (main_health.UNKNOWN, "")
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


def fresh(repo, main, current):
    github.require(github.ref("heads/main") == main, "main moved, waiting for the next tick")
    github.require(tag_exists(repo, current), "another version is pending")


def act(repo, main, state, decision):
    """Apply only a re-observed decision. The merge API compares the exact head again."""
    pr = state.pr
    github.require(decision == decide(state), "state does not authorize the requested action")
    if decision.issue or decision.retry_tag:
        github.require(github.ref("heads/main") == main, "main moved")
    if decision.issue:
        github.report(decision.issue)
    if decision.retry_tag and not tag_exists(repo, state.current):
        github.retry_tag()
    if not pr:
        return
    if decision.action not in ("ASK", "MERGE") and pr.labelled == decision.landing:
        return
    fresh(repo, main, state.current)
    current = github.pull(pr.number, pr.head)
    github.require(
        current["user"]["login"] == branch.APP
        and current["user"]["type"] == "Bot"
        and current["title"] == branch.title(pr.version),
        "PR identity changed",
    )
    github.require(github.reviews(pr.number) == pr.reviews, "reviews changed before write")
    if decision.action in ("ASK", "MERGE"):
        github.require(github.ci_fast(pr.number, pr.head), "ci-fast changed before write")
        github.require(not tag_exists(repo, state.target), "target tag appeared")
        if decision.action == "MERGE":
            github.require(current["mergeable"] is True, "no longer mergeable")
        else:
            github.require(not github.requested(current, pr.version), "already requested")
    github.require(Settings.read(github.variables()) == state.settings, "release settings changed")
    if pr.labelled != decision.landing:
        with github.app_token():
            github.landing(pr.number, decision.landing)
    if decision.action not in ("ASK", "MERGE"):
        return
    fresh(repo, main, state.current)
    github.require(Settings.read(github.variables()) == state.settings, "release settings changed")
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
    Settings.read(github.variables())
    head = github.ref(f"heads/{branch.BRANCH}")
    pr = github.proposal(head)
    if head:
        try:
            verified(repo, head, info.base)
            if pr and pr["user"]["login"] != branch.APP:
                raise branch.Foreign("the PR author is not the release App")
        except branch.Foreign as error:
            github.report(f"Refusing to overwrite {branch.BRANCH} ({head}). {error}")
            raise
    github.require(head == info.previous, "release branch changed during the build")
    fresh(repo, info.base, plan.current)
    github.require(not tag_exists(repo, plan.version), "target tag appeared")
    commit = branch.create_commit(repo, info, tree)
    with github.app_token():
        branch.push(repo, commit, head)
        github.propose(pr, info.version)


def output(**values):
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
        for key, value in values.items():
            github.require("\n" not in str(value) and "\r" not in str(value), "invalid job output")
            print(f"{key}={value}", file=stream)


def run(job, env, repo):
    github.require(job in ("decide", "patch", "propose", "merge"), "unknown job")
    github.require(
        env["GITHUB_REPOSITORY"] == github.REPO
        and env["GITHUB_REF"] == "refs/heads/main"
        and env["GITHUB_EVENT_NAME"] in ("schedule", "workflow_dispatch"),
        "the release train runs only from main",
    )
    main = env["GITHUB_SHA"]
    github.require(
        branch.SHA.fullmatch(main) and prepare.git(repo, "rev-parse", "HEAD") == main,
        "checkout is not the event commit",
    )
    if job in ("patch", "propose"):
        info = branch.Generation(
            main,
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
            github.require(env["DRY_RUN"] == "false", "no writes on dry runs")
            propose(repo, info, patch, env["ARTIFACT"])
        return
    now = datetime.now(timezone.utc)
    if job == "decide":
        settings = Settings.read(env)
    else:
        github.require(env["DRY_RUN"] == "false", "no writes on dry runs")
        if env["EXPECTED"] == "WAIT_PENDING":
            settings = Settings.read(env)
        else:
            github.check_app()
            settings = Settings.read(github.variables())
    state, previous = observe(repo, now, settings, env["OVERRIDE"] or None, env["IMMEDIATE"] == "true")
    decision = decide(state)
    line = f"{decision.action} — {decision.reason}"
    print(line)
    if job == "decide":
        with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as stream:
            print("### Release train", bot_issues_summary(line), sep="\n\n", file=stream)
        output(
            action=decision.action,
            version=state.target or "",
            stamp=int(now.timestamp()),
            previous=previous,
            base=main,
            dry_run=env["DRY_RUN"],
            act=str(
                bool(
                    decision.retry_tag
                    or decision.issue
                    or decision.action in ("ASK", "MERGE")
                    or (state.pr and state.pr.labelled != decision.landing)
                )
            ).lower(),
        )
    else:
        github.require(
            decision.action == env["EXPECTED"]
            and previous == env["PREVIOUS"]
            and (state.target or "") == env["VERSION"],
            "decision changed since the snapshot",
        )
        act(repo, main, state, decision)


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
