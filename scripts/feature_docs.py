#!/usr/bin/env python3
"""Build the docs of every workspace crate without its features, and with each feature alone.

ci.yml builds the docs with the default features and with all features. A link from a
doc-comment that is always compiled to an item behind a feature resolves with all features, and
breaks for a reader who builds the docs with only some of them (#2454). This finds those links.
Point such a comment at the item in backticks, without a link. The build also needs each feature
to compile alone.

  python3 scripts/feature_docs.py                       everything (hundreds of builds)
  python3 scripts/feature_docs.py -p sparq-server       one crate; repeat -p for more
  python3 scripts/feature_docs.py --list                print the feature sets and build nothing
"""
from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time


# Builds that are known to fail, as (crate, feature): why. One that passes must leave this list.
KNOWN = {
    ("sparq-solid", "pattern-scope"): "two links in src/pattern_scope.rs, after #7760",
}


def workspace() -> list[dict]:
    out = subprocess.run(["cargo", "metadata", "--no-deps", "--locked", "--format-version", "1"],
                         check=True, capture_output=True, text=True).stdout
    return sorted(json.loads(out)["packages"], key=lambda p: p["name"])


def feature_sets(package: dict) -> list[str]:
    """What to build: "" is no feature at all. ci.yml has the default set and all features."""
    features = package["features"]

    def closure(names: list[str]) -> frozenset[str]:
        seen, todo = set(), list(names)
        while todo:
            name = todo.pop()
            if name not in seen:
                seen.add(name)
                todo += features.get(name, [])
        return frozenset(seen - {"default"})

    covered = {closure(["default"]), closure(list(features))}
    sets = []
    for name in ["", *sorted(set(features) - {"default"})]:
        enabled = closure([name] if name else [])
        if enabled not in covered:
            covered.add(enabled)
            sets.append(name)
    return sets


def command(crate: str, feature: str) -> list[str]:
    return ["cargo", "doc", "--locked", "--no-deps", "-p", crate, "--no-default-features",
            *(["--features", feature] if feature else [])]


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("-p", "--package", action="append", default=[])
    parser.add_argument("--list", action="store_true")
    args = parser.parse_args(argv)

    packages = workspace()
    if unknown := set(args.package) - {p["name"] for p in packages}:
        parser.error(f"not in the workspace: {', '.join(sorted(unknown))}")
    if args.package:
        packages = [p for p in packages if p["name"] in args.package]
    builds = [(p["name"], feature) for p in packages for feature in feature_sets(p)]
    if args.list:
        for build in builds:
            print(" ".join(command(*build)))
        return 0

    environment = {**os.environ, "RUSTDOCFLAGS": "-D warnings"}
    failed = []
    for crate, feature in builds:
        start = time.monotonic()
        done = subprocess.run(command(crate, feature), env=environment, text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, errors="replace")
        known = KNOWN.get((crate, feature))
        verdict = "FAILED" if done.returncode else "ok"
        print(f"{verdict:6} {time.monotonic() - start:6.1f}s  {crate}  {feature or '(no features)'}"
              + (f"  (known: {known})" if known else ""), flush=True)
        if bool(done.returncode) != bool(known):
            failed.append((crate, feature))
            print(done.stdout, flush=True)
    print(f"{len(builds)} builds, {len(failed)} failed")
    for build in failed:
        print(f"::error::RUSTDOCFLAGS='-D warnings' {' '.join(command(*build))}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
