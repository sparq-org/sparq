#!/usr/bin/env python3
"""Nothing on the required check's slow list may stop running before a merge.

`.config/nextest.toml`'s `[sparq.slow-tests]` table is the ONE place a test is declared
too slow for the required job's quick tier. It is the input to four things that must
agree:

  * `profile.quick.default-filter` — the filter that leaves those tests out of the quick
    tier. It must be exactly `not (<union of the entries' filters>)`, so the quick tier
    can neither skip more than is declared nor run a declared entry by accident.
  * `profile.ci` — the profile the FULL tier and main select. It must declare NO
    `default-filter`: the full tier runs everything, and the entries it does exclude on
    the command line are excluded because a dedicated step runs them instead.
  * `main_step` — the step that still runs the entry after the merge. It must be a real
    step of `.github/workflows/ci-main.yml`, whose every job runs on main after merges, and
    that step's COMMAND must name the entry's package and its exact test binary and must
    not swallow a failure. A step that keeps its name while losing `--test <binary>`, or
    that gains `|| true`, has stopped running the test.
  * main's own nextest legs — a `-E` in ci-main.yml that excludes a slow-list binary must
    exclude exactly `not (<union>)`, because those tests are excluded there only on the
    promise that `main_step` runs them.

And the quick profile's retry policy must match `ci`'s, because a quick-tier run is
otherwise a different flake posture wearing the same required check's name.

EVERY FILTER IS `package(=P) & binary(=B)`. `binary(durable_restart)` is a SUBSTRING
match over every crate's test binaries, so a `tests/durable_restart.rs` added to another
crate would be dropped from the quick tier, from the full tier and from main's nextest
legs while the dedicated step names one package only — a test that runs nowhere, and a
green run. No workflow may use the unscoped form.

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
#: The required check: one job, pull requests and the merge queue.
GATE = ".github/workflows/ci-fast.yml"
#: The same suite after the merge: the per-job layout, and the slow list's own step.
MAIN = ".github/workflows/ci-main.yml"
WORKFLOW_DIR = ".github/workflows"

ENTRY_RE = re.compile(
    r'^\s*\{\s*filter\s*=\s*"(?P<filter>[^"]*)"\s*,'
    r'\s*reason\s*=\s*"(?P<reason>[^"]*)"\s*,'
    r'\s*main_step\s*=\s*"(?P<main_step>[^"]*)"\s*\}\s*,?\s*$')
#: The only filter shape an entry may have: one exact package, one exact binary.
SHAPE_RE = re.compile(r"^package\(=(?P<package>[A-Za-z0-9_.-]+)\)"
                      r" & binary\(=(?P<binary>[A-Za-z0-9_.-]+)\)$")
TABLE_RE = re.compile(r"(?ms)^\[sparq\.slow-tests\]\s*$.*?^entries\s*=\s*\[(.*?)^\]\s*$")
# A profile table and its body, up to the next top-level `[...]`.
PROFILE_RE = re.compile(r"(?ms)^\[profile\.(?P<name>[\w-]+)\]\s*$(?P<body>.*?)(?=^\[|\Z)")
KEY_RE = r"^\s*{}\s*=\s*(?P<value>.+?)\s*$"
# A job id at indent 2 after the `jobs:` line, and a step at indent 6.
JOB_RE = re.compile(r"(?m)^  (?P<id>[A-Za-z0-9_-]+):\s*$")
STEP_RE = re.compile(r"(?m)^      - (?:name: (?P<name>.+?)\s*$|uses:|run:)")
# A `cargo nextest run` command line, to the end of its (possibly folded) run: block.
NEXTEST_RUN_RE = re.compile(r"(?s)cargo nextest run .*?(?=\n *(?:- name:|- uses:|#|\w+:))")
FILTER_FLAG_RE = re.compile(r"(?:-E|--filter-expr) ")
#: `binary(x)` — the substring form. `binary(=x)` is the exact form and is fine.
UNSCOPED_BINARY_RE = re.compile(r"binary\((?!=)")
#: Ways a step can run its command and still report success.
SWALLOWS = ("|| true", "|| :", "continue-on-error: true", "set +e", "|| exit 0")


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


def _steps(block: str) -> dict[str, str]:
    """{step name: the step's own text} — so a step's COMMAND can be checked, not its name."""
    bounds = [(m["name"], m.start()) for m in STEP_RE.finditer(block)]
    out: dict[str, str] = {}
    for i, (name, start) in enumerate(bounds):
        end = bounds[i + 1][1] if i + 1 < len(bounds) else len(block)
        if name is not None:
            out[name] = block[start:end]
    return out


def problems(root: Path = ROOT) -> list[str]:
    text = (root / NEXTEST).read_text(encoding="utf-8")
    gate = (root / GATE).read_text(encoding="utf-8")
    main = (root / MAIN).read_text(encoding="utf-8")
    entries = _entries(text)
    profiles = _profiles(text)
    bad: list[str] = []

    shapes: dict[str, re.Match[str] | None] = {}
    for entry in entries:
        shapes[entry["filter"]] = SHAPE_RE.match(entry["filter"])
        if shapes[entry["filter"]] is None:
            bad.append(f"slow-list filter {entry['filter']!r} is not `package(=P) & binary(=B)` "
                       "— an unscoped or inexact filter drops another crate's same-named "
                       "test binary from every tier at once")
        if not entry["reason"].strip():
            bad.append(f"slow-list entry {entry['filter']!r} has no reason")
        if not entry["main_step"].strip():
            bad.append(f"slow-list entry {entry['filter']!r} names no main_step")

    if "quick" not in profiles:
        return bad + [f"{NEXTEST}: no `[profile.quick]`, so the quick tier has no profile"]

    union = " + ".join(e["filter"] for e in entries)
    want = f"not ({union})"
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

    # No workflow may use nextest's SUBSTRING binary form.
    for path in sorted((root / WORKFLOW_DIR).glob("*.yml")):
        for line_no, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if UNSCOPED_BINARY_RE.search(line):
                bad.append(f"{WORKFLOW_DIR}/{path.name}:{line_no} uses nextest's substring "
                           "`binary(x)`; write `package(=P) & binary(=x)`")

    # The required job's own nextest legs select the profile from the plan, so on a FULL
    # tier they select `ci` — under which NOTHING filters the slow list out. Each of them
    # must therefore pass a filter expression; what each expression SAYS is rendered from
    # this same table by scripts/ci_fast_scope.py and pinned by test_ci_fast_scope.py. A
    # leg with no `-E` at all would run these tests multi-threaded under nextest as well
    # as in their single-threaded dedicated step, which is how they were segregated in the
    # first place.
    for command in NEXTEST_RUN_RE.findall(_jobs(gate).get("ci-fast", "")):
        if not FILTER_FLAG_RE.search(command):
            bad.append("a `cargo nextest run` in the required `ci-fast` job passes no "
                       "filter expression, so a full tier would run the slow list under "
                       "nextest too: {}".format(" ".join(command.split())))

    main_jobs = _jobs(main)
    main_steps = {name: block for job in main_jobs.values()
                  for name, block in _steps(job).items()}
    binaries = [m["binary"] for m in shapes.values() if m]

    # main excludes these tests from its nextest legs only because a dedicated step runs
    # them, so the exclusion must be exactly the list and nothing more.
    for command in NEXTEST_RUN_RE.findall(main):
        flat = " ".join(command.split())
        if any(b in flat for b in binaries) and f"not ({union})" not in flat:
            bad.append(f"a `cargo nextest run` in {MAIN} excludes a slow-list binary but not "
                       f"exactly `not ({union})`: {flat}")

    for entry in entries:
        name = entry["main_step"].strip()
        shape = shapes[entry["filter"]]
        if not name or not shape:
            continue
        block = main_steps.get(name)
        if block is None:
            bad.append(f"slow-list main_step {name!r} is not a step of {MAIN}, every job of "
                       "which runs on main after merges — the test would stop running before "
                       "a merge")
            continue
        flat = " ".join(block.split())
        package, binary = shape["package"], shape["binary"]
        if f"-p {package}" not in flat and f"--package {package}" not in flat:
            bad.append(f"the {name!r} step does not name `-p {package}`, the package of "
                       f"slow-list entry {entry['filter']!r}")
        if f"--test {binary}" not in flat and f"binary(={binary})" not in flat:
            bad.append(f"the {name!r} step does not run `{binary}` (no `--test {binary}`): "
                       "the step kept its name while the test stopped running")
        for swallow in SWALLOWS:
            if swallow in flat:
                bad.append(f"the {name!r} step contains {swallow!r}, so a failure of a "
                           "slow-list test would not red main")
    return bad


def _self_test() -> None:
    """The checker must RED on each defect it claims to catch."""
    base = {NEXTEST: (ROOT / NEXTEST).read_text(encoding="utf-8"),
            GATE: (ROOT / GATE).read_text(encoding="utf-8"),
            MAIN: (ROOT / MAIN).read_text(encoding="utf-8")}
    entries = _entries(base[NEXTEST])
    first, second = entries[0], entries[1]
    step = first["main_step"]
    cases = {
        "a dropped filter": {NEXTEST: base[NEXTEST].replace(f' + {second["filter"]})', ")")},
        "an entry with no reason": {
            NEXTEST: base[NEXTEST].replace(f'reason = "{first["reason"]}"', 'reason = ""')},
        "an unscoped slow-list filter": {
            NEXTEST: base[NEXTEST].replace(first["filter"], "binary(durable_restart)")},
        "a default-filter on the ci profile": {
            NEXTEST: base[NEXTEST].replace("[profile.ci]\n",
                                           "[profile.ci]\ndefault-filter = 'all()'\n")},
        "a quick profile that retries differently": {
            NEXTEST: base[NEXTEST].replace("[profile.quick]\nretries = 2",
                                           "[profile.quick]\nretries = 0")},
        "a renamed main step": {MAIN: base[MAIN].replace(step, "Renamed")},
        "a main step that no longer runs the test": {
            MAIN: base[MAIN].replace(" --test backup_restore", "")},
        "a main step that swallows its failure": {
            MAIN: base[MAIN].replace("-- --test-threads=1", "-- --test-threads=1 || true")},
        "an unscoped binary filter in a workflow": {
            MAIN: base[MAIN].replace("package(=sparq-lws-core) & binary(=durable_restart)",
                                     "binary(durable_restart)")},
        "a gate nextest leg with no filter expression": {
            GATE: base[GATE].replace('--no-fail-fast -E "not ($SLOW)"', "--no-fail-fast", 1)},
    }
    for label, overrides in cases.items():
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".config").mkdir()
            (root / WORKFLOW_DIR).mkdir(parents=True)
            for name, content in {**base, **overrides}.items():
                (root / name).write_text(content, encoding="utf-8")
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
    entries = _entries((ROOT / NEXTEST).read_text(encoding="utf-8"))
    print(f"slow list ok: {len(entries)} entries, each an exact package-and-binary pair with "
          "a reason and a step whose command still runs it after the merge")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
