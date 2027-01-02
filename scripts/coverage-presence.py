#!/usr/bin/env python3
# Per-crate test-PRESENCE gate (sq-hbg7).
#
# A line-% ratchet can MISS a whole crate going untested: delete every test in a crate
# and its line% just drops a little (or, for a subprocess-driven crate like sparq-cli,
# not at all). This gate guards the COUNT of test functions per crate and whether the
# crate keeps its integration-tests dir — so losing a crate's tests fails CI even when
# the % gate wouldn't notice. Mirrors the conformance/coverage ratchet idiom: a checked
# in floor (bench/coverage-presence.json) that may only RISE.
#
# It counts `#[test]` / `#[tokio::test]` / `#[rstest]` attribute occurrences across each
# crate's *.rs (src + tests), purely from source — NO compile, so it is fast and runs
# every commit. The count is a FLOOR (>=), not an exact match, so adding tests is always
# fine; removing them below the recorded floor fails.
#
#   --seed                 (re)generate bench/coverage-presence.json from the tree
#   --check                FAIL if any crate dropped below its recorded test count, or
#                          lost its integration-tests dir (had_integration_dir: true ->
#                          now absent), or if a crate under crates/ has no row at all.
#   --allow-lower          permit --seed to LOWER a count (deliberate test removal).
import argparse, os, re, sys

if __spec__ and __spec__.parent:
    from .lib import ratchet, unsafe_register
else:
    # Isolated interpreters and file loaders can omit the script directory.
    sys.path.insert(0, os.path.dirname(os.path.realpath(__file__)))
    try:
        from lib import ratchet, unsafe_register
    finally:
        sys.path.pop(0)

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
CRATES_DIR = os.path.join(ROOT, "crates")
DEFAULT = ratchet.baseline_path(__file__, "coverage-presence.json")

# Harness/binding crates that legitimately carry few/no #[test]s — recorded but their
# count floor is 0 (presence of the dir is still tracked where applicable).
NO_TEST_CRATES = {
    "sparq-bench": "perf-harness crate (benchmarks, not #[test]s)",
    "sparq-py": "pyo3 bindings; tested via pytest, not Rust #[test] (see crates/sparq-py/tests)",
}

# `#[tokio::test(flavor = "...")]` counts too: some crates write nearly all their tests that way.
TEST_ATTR = re.compile(
    r'#\s*\[\s*(?:(?:(?:tokio|async_std)\s*::\s*)?test(?:\s*\([^\]]*\))?|rstest)\s*\]')

def count_tests(crate_dir):
    n = 0
    for base, dirs, files in os.walk(crate_dir, onerror=ratchet.raise_walk_error):
        if "target" in dirs:
            dirs.remove("target")
        for fn in files:
            if not fn.endswith(".rs"):
                continue
            with open(os.path.join(base, fn), encoding="utf-8", errors="replace") as f:
                source = f.read()
            if "test" in source:
                n += len(TEST_ATTR.findall(unsafe_register.mask_rust(source)))
    return n

def scan():
    out = {}
    for crate in ratchet.crates_on_disk(CRATES_DIR):
        cdir = os.path.join(CRATES_DIR, crate)
        out[crate] = {
            "tests": count_tests(cdir),
            "integration_dir": os.path.isdir(os.path.join(cdir, "tests")),
        }
    return out

def seed(path, allow_lower):
    cur = scan()
    existing = ratchet.existing_crates(path)
    changes = ratchet.Seed(ratchet.FLOOR, allow_lower)
    res = {}
    for crate, info in cur.items():
        proposed = 0 if crate in NO_TEST_CRATES else info["tests"]
        prev = existing.get(crate)
        previous = prev.get("min_tests", 0) if prev is not None else None
        chosen = changes.choose(crate, previous, proposed, is_new=prev is None)
        # Only a strictly higher retained floor overrides the measured integer.
        # This also replaces an equivalent decimal or an unordered NaN.
        floor = chosen if chosen > proposed else proposed
        entry = {"min_tests": floor, "had_integration_dir": info["integration_dir"]}
        if not allow_lower and prev and prev.get("had_integration_dir"):
            entry["had_integration_dir"] = True
        if crate in NO_TEST_CRATES:
            entry["note"] = NO_TEST_CRATES[crate]
        res[crate] = entry
    doc = {
        "_comment": [
            "TEST-PRESENCE gate (sq-hbg7). Per-crate FLOOR on the number of "
            "#[test]/#[tokio::test]/#[rstest] functions + whether the crate keeps its "
            "tests/ integration dir. Catches a whole crate losing its tests — which the "
            "line-% ratchet (bench/coverage-floor.json) can miss (esp. the subprocess-"
            "driven sparq-cli). Counts are FLOORS (>=); adding tests is always fine.",
            "Counted from source (no compile) by scripts/coverage-presence.py, run every "
            "commit by the .github/workflows/ci.yml coverage job. The floor only RISES "
            "(--seed will not lower without --allow-lower). Regenerate after adding tests: "
            "scripts/coverage-presence.py --seed.",
        ],
        "crates": res,
    }
    return changes.write(path, doc)

def check(path):
    floors = ratchet.load(path)["crates"]
    cur = scan()
    missing = ratchet.missing_rows(floors, cur)
    fails, oks = [], []
    for crate, fentry in sorted(floors.items()):
        if crate in missing:
            fails.append(f"{crate}: crate DISAPPEARED from crates/ (was tracked)")
            continue
        info = cur[crate]
        mn = fentry.get("min_tests", 0)
        if ratchet.FLOOR.regressed(info["tests"], mn):
            fails.append(f"{crate}: {info['tests']} tests < floor {mn} "
                         f"(tests removed?)")
        elif fentry.get("had_integration_dir") and not info["integration_dir"]:
            fails.append(f"{crate}: lost its tests/ integration dir")
        else:
            oks.append(f"{crate}: {info['tests']} tests (floor {mn})"
                       + (" +integ" if info["integration_dir"] else ""))
    # Without this arm a new crate is never gated and the file drifts silently (#5140).
    untracked = [crate for crate in cur if crate not in floors]
    for o in oks:   print(f"  ok   {o}")
    # One line for each fault, and no count: scripts/ci-new-failure.sh compares these lines with
    # those of the base commit.
    for fl in fails: print(f"  - {fl}")
    if fails:
        ratchet.error("test-presence gate: a crate regressed. Put the tests "
                      "back or, if they went for a reason, edit that crate's row in "
                      "bench/coverage-presence.json and give the reason in its note")
    for crate in untracked:
        ratchet.error(f"no test-presence floor for {crate}; run scripts/coverage-presence.py --seed")
    print(f"\npresence gate: {len(oks)} ok / {len(fails)} fail")
    return 1 if fails or untracked else 0

def main():
    ap = argparse.ArgumentParser(description="per-crate test-presence ratchet gate")
    ratchet.add_modes(ap)
    ap.add_argument("--file", default=DEFAULT)
    ratchet.add_options(ap, ratchet.FLOOR)
    a = ap.parse_args()
    p = os.path.abspath(a.file)
    sys.exit(seed(p, a.allow_lower) if a.seed else check(p))

if __name__ == "__main__":
    main()
