#!/usr/bin/env python3
"""Decide whether the answer-receipt pin check is enforced on this commit.

`zk/sparql-evaluator/fixtures/answers-authrdf-pin.json` records the guest image of a
release. Every engine change after that refresh moves the image, so on `main` the pin
stops matching the built guest almost at once — and because the comparison lived in the
middle of the exact-evaluator job, it took the real proof and the evidence upload down
with it. This script decides; `answer_fixture_matches_the_embedded_guest` obeys.

  * ENFORCED while the workspace version has **no** `v<version>` tag on the remote: a
    release is pending, so the pin is a claim about the commit that will be tagged and it
    has to be true before the tag is cut.
  * NOT ENFORCED once that tag exists: the pin is then the historical record of a shipped
    release, and `main` is expected to have moved past it.

FAIL CLOSED. An unreadable tag list, an unreadable manifest, a missing repository name —
anything at all unexpected — enforces. Only an answered, **exact** `refs/tags/v<version>`
match relaxes the check, so a prefix hit like `v0.1.10` for version `0.1.1` cannot.

It writes `SPARQ_ANSWER_PIN_DRIFT_OK=released` to `$GITHUB_ENV` only in the relaxed case;
the test enforces when that variable is unset or holds anything else. It prints the reason
either way and always exits 0: this script decides what to require, it never judges, so it
can never be the thing that reddens the lane.
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
SENTINEL = "released"
VARIABLE = "SPARQ_ANSWER_PIN_DRIFT_OK"


class Unreadable(RuntimeError):
    """Something this script needed could not be read. Enforce."""


def workspace_version(root: Path | None = None) -> str:
    """`[workspace.package].version` from the root manifest."""
    manifest = (root or ROOT) / "Cargo.toml"
    try:
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise Unreadable(f"{manifest}: {exc}") from exc
    version = data.get("workspace", {}).get("package", {}).get("version")
    if not isinstance(version, str) or not version:
        raise Unreadable(f"{manifest}: no [workspace.package].version")
    return version


def release_tag_exists(version: str, run=None) -> bool:
    """Is there an exact `refs/tags/v<version>` on the remote?"""
    repository = os.environ.get("GITHUB_REPOSITORY")
    if not repository:
        raise Unreadable("GITHUB_REPOSITORY is unset, so the tag list cannot be read")
    wanted = f"refs/tags/v{version}"
    runner = run or (lambda argv: subprocess.run(
        argv, check=True, stdout=subprocess.PIPE, text=True).stdout)
    try:
        # matching-refs answers a PREFIX, so `v0.1.1` also returns `v0.1.10`.
        # Compare the whole ref: a prefix hit is not this version's tag.
        raw = runner(["gh", "api", f"repos/{repository}/git/matching-refs/tags/v{version}"])
        refs = json.loads(raw)
    except (subprocess.CalledProcessError, json.JSONDecodeError, OSError) as exc:
        raise Unreadable(f"could not read the remote tag list: {exc}") from exc
    if not isinstance(refs, list):
        raise Unreadable(f"unexpected answer for the tag list: {refs!r}")
    return any(isinstance(r, dict) and r.get("ref") == wanted for r in refs)


def decide(root: Path | None = None, run=None) -> tuple[bool, str]:
    """(enforced, the reason to print)."""
    try:
        version = workspace_version(root)
    except Unreadable as exc:
        return True, f"ENFORCED: {exc}"
    try:
        released = release_tag_exists(version, run)
    except Unreadable as exc:
        return True, f"ENFORCED: {exc}"
    if released:
        return False, (
            f"NOT ENFORCED: v{version} is already tagged on the remote, so "
            "answers-authrdf-pin.json is the record of that release, not a claim about "
            "this commit. The engine is expected to have moved past it. Refresh the pin "
            "as part of preparing the next release: the check is enforced again as soon "
            "as the workspace version has no tag."
        )
    return True, (
        f"ENFORCED: no v{version} tag on the remote, so a release of {version} is pending "
        "and answers-authrdf-pin.json must match the guest this commit builds. If this "
        "fails, refresh the pin before cutting the tag."
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--print-variable", action="store_true",
                        help="print the variable assignment instead of writing $GITHUB_ENV")
    args = parser.parse_args(argv)
    enforced, reason = decide()
    print(f"answer-receipt pin: {reason}")
    if enforced:
        return 0
    assignment = f"{VARIABLE}={SENTINEL}"
    if args.print_variable:
        print(assignment)
    environment = os.environ.get("GITHUB_ENV")
    if environment:
        with open(environment, "a", encoding="utf-8") as handle:
            handle.write(f"{assignment}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
