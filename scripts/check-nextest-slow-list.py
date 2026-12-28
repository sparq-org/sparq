#!/usr/bin/env python3
"""Nothing on ci-fast's slow list may stop running before a merge.

`.config/nextest.toml`'s `[sparq.slow-tests]` table is the ONE place a test is declared
too slow for ci-fast's quick tier. It is the input to three things that must agree:

  * `profile.quick.default-filter` — the filter that leaves those tests out of the quick
    tier. It must be exactly `not (<union of the entries' filters>)`, so the quick tier
    can neither skip more than is declared nor run a declared entry by accident.
  * `profile.ci` — the profile the FULL tier and main select. It must declare NO
    `default-filter`: the full tier runs everything, and the entries it does exclude on
    the command line are excluded because `main_step` runs them instead.
  * `main_step` — the ci-fast step that still runs the entry on a push to main. It must
    be a real step of `.github/workflows/ci-fast.yml` inside a job that runs when the
    event is NOT a pull request, i.e. in main's per-job layout.

And the quick profile's retry policy must match `ci`'s, because a quick-tier run is
otherwise a different flake posture wearing the same required check's name.

    python3 scripts/check-nextest-slow-list.py [--self-test]

Stdlib only (no PyYAML): this runs in docs-quality's dependency-free `ci-scripts` job.
"""

from __future__ import annotations

import re
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NEXTEST = ".config/nextest.toml"
WORKFLOW = ".github/workflows/ci-fast.yml"

ENTRY_RE = re.compile(
    r'^\s*\{\s*filter\s*=\s*"(?P<filter>[^"]*)"\s*,'
    r'\s*reason\s*=\s*"(?P<reason>[^"]*)"\s*,'
    r'\s*main_step\s*=\s*"(?P<main_step>[^"]*)"\s*\}\s*,?\s*$')
TABLE_RE = re.compile(r"(?ms)^\[sparq\.slow-tests\]\s*$.*?^entries\s*=\s*\[(.*?)^\]\s*$")
# A profile table and its body, up to the next top-level `[...]`.
PROFILE_RE = re.compile(r"(?ms)^\[profile\.(?P<name>[\w-]+)\]\s*$(?P<body>.*?)(?=^\[|\Z)")
KEY_RE = r"^\s*{}\s*=\s*(?P<value>.+?)\s*$"
# A job id at indent 2 after the `jobs:` line, and the step names at indent 6.
JOB_RE = re.compile(r"(?m)^  (?P<id>[A-Za-z0-9_-]+):\s*$")
STEP_NAME_RE = re.compile(r"(?m)^      - name: (?P<name>.+?)\s*$")
NOT_PR = "if: github.event_name != 'pull_request'"
# A `cargo nextest run` command line, to the end of its (possibly folded) run: block.
NEXTEST_RUN_RE = re.compile(r"(?s)cargo nextest run .*?(?=\n *(?:- name:|- uses:|#|\w+:))")
FILTER_FLAG_RE = re.compile(r"(?:-E|--filter-expr) ")


def _entries(text: str) -> list[dict[str, str]]:
    table = TABLE_RE.search(text)
    if not table:
        raise SystemExit(f"{NEXTEST}: no `[sparq.slow-tests]` `entries = [...]` table")
    out = []
    for line in table[1].splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        match = ENTRY_RE.match(line)
        if not match:
            raise SystemExit(f"{NEXTEST}: malformed slow-list entry: {line.strip()}")
        out.append(match.groupdict())
    if not out:
        raise SystemExit(f"{NEXTEST}: the slow list is empty — delete `profile.quick` instead")
    return out


def _profiles(text: str) -> dict[str, str]:
    return {m["name"]: m["body"] for m in PROFILE_RE.finditer(text)}


def _key(body: str, key: str) -> str | None:
    match = re.search(KEY_RE.format(re.escape(key)), body, re.M)
    return match["value"] if match else None


def _jobs(text: str) -> dict[str, str]:
    """{job id: block text} for the workflow's `jobs:` mapping."""
    body = text.split("\njobs:\n", 1)[1]
    bounds = [(m["id"], m.start()) for m in JOB_RE.finditer(body)]
    return {name: body[start:(bounds[i + 1][1] if i + 1 < len(bounds) else len(body))]
            for i, (name, start) in enumerate(bounds)}


def problems(root: Path = ROOT) -> list[str]:
    text = (root / NEXTEST).read_text(encoding="utf-8")
    workflow = (root / WORKFLOW).read_text(encoding="utf-8")
    entries = _entries(text)
    profiles = _profiles(text)
    bad: list[str] = []

    for entry in entries:
        if not entry["reason"].strip():
            bad.append(f"slow-list entry {entry['filter']!r} has no reason")
        if not entry["main_step"].strip():
            bad.append(f"slow-list entry {entry['filter']!r} names no main_step")

    if "quick" not in profiles:
        return bad + [f"{NEXTEST}: no `[profile.quick]`, so the quick tier has no profile"]

    want = "not ({})".format(" + ".join(e["filter"] for e in entries))
    got = (_key(profiles["quick"], "default-filter") or "").strip("'\"")
    if got != want:
        bad.append(f"profile.quick.default-filter is {got!r}, the slow list says {want!r}")

    if "ci" not in profiles:
        bad.append(f"{NEXTEST}: no `[profile.ci]`, which the full tier and main select")
    else:
        if _key(profiles["ci"], "default-filter") is not None:
            bad.append("profile.ci must declare no `default-filter`: it runs every test")
        for key in ("retries", "final-status-level"):
            if _key(profiles["quick"], key) != _key(profiles["ci"], key):
                bad.append(f"profile.quick `{key}` differs from profile.ci's — a quick-tier "
                           "run would wear the required check's name with another flake posture")

    jobs = _jobs(workflow)

    # The required job's own nextest legs select the profile from the plan, so on a FULL
    # tier they select `ci` — under which NOTHING filters the slow list out. Each of them
    # must therefore pass a filter expression; what each expression SAYS is rendered from
    # this same table by scripts/ci_fast_scope.py and pinned by test_ci_fast_scope.py. A
    # leg with no `-E` at all would run these tests multi-threaded under nextest as well
    # as in their single-threaded dedicated step, which is how they were segregated in the
    # first place. (Main's own jobs are not checked here: main is meant to run everything.)
    for command in NEXTEST_RUN_RE.findall(jobs.get("ci-fast", "")):
        if not FILTER_FLAG_RE.search(command):
            bad.append("a `cargo nextest run` in the required `ci-fast` job passes no "
                       "filter expression, so a full tier would run the slow list under "
                       "nextest too: {}".format(" ".join(command.split())))

    on_main = {name: block for name, block in jobs.items() if NOT_PR in block}
    if not on_main:
        bad.append(f"{WORKFLOW}: no job carries `{NOT_PR}`, so nothing here runs only on main")
    for entry in {e["main_step"] for e in entries if e["main_step"].strip()}:
        where = [name for name, block in on_main.items()
                 if entry in STEP_NAME_RE.findall(block)]
        if not where:
            bad.append(f"slow-list main_step {entry!r} is not a step of any {WORKFLOW} job that "
                       "runs on a push to main — the test would stop running before a merge")
    return bad


def _self_test() -> None:
    """The checker must RED on each defect it claims to catch."""
    base_nextest = (ROOT / NEXTEST).read_text(encoding="utf-8")
    base_workflow = (ROOT / WORKFLOW).read_text(encoding="utf-8")
    entries = _entries(base_nextest)
    first = entries[0]
    cases = {
        "a dropped filter": (
            base_nextest.replace(f' + {entries[1]["filter"]})', ")"), base_workflow),
        "an entry with no reason": (
            base_nextest.replace(f'reason = "{first["reason"]}"', 'reason = ""'), base_workflow),
        "a default-filter on the ci profile": (
            base_nextest.replace("[profile.ci]\n", "[profile.ci]\ndefault-filter = 'all()'\n"),
            base_workflow),
        "a quick profile that retries differently": (
            base_nextest.replace("[profile.quick]\nretries = 2", "[profile.quick]\nretries = 0"),
            base_workflow),
        "a renamed main step": (
            base_nextest, base_workflow.replace(first["main_step"], "Renamed")),
        "a gate nextest leg with no filter expression": (
            base_nextest,
            base_workflow.replace('--no-fail-fast -E "not ($SLOW)"', "--no-fail-fast", 1)),
    }
    for label, (nextest, workflow) in cases.items():
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".config").mkdir()
            (root / ".github/workflows").mkdir(parents=True)
            (root / NEXTEST).write_text(nextest, encoding="utf-8")
            (root / WORKFLOW).write_text(workflow, encoding="utf-8")
            found = problems(root)
            assert found, f"self-test: {label} was not caught"
            print(f"  caught {label}: {found[0]}")
    assert not problems(), "self-test: the repository itself must be clean"
    print("self-test: ok")


def main(argv: list[str]) -> int:
    if "--self-test" in argv:
        _self_test()
        return 0
    found = problems()
    for line in found:
        print(f"::error::{line}", file=sys.stderr)
    if found:
        return 1
    print(f"slow list ok: {len(_entries((ROOT / NEXTEST).read_text(encoding='utf-8')))} "
          "entries, each with a reason and a step that still runs it on main")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
