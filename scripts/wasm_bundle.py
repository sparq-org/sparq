#!/usr/bin/env python3
"""Content key, outputs and build of one browser bundle, for .github/actions/wasm-bundle.

The cached value is a BUILD OUTPUT, so its key must change with everything the build reads: a
stale bundle would hide a failure. `key` hashes the committed content of the crate's path
dependencies plus the build recipe; `build` refuses a bundle for which cargo read any other file.

    python3 scripts/wasm_bundle.py describe BUNDLE   # GITHUB_OUTPUT lines: key, paths
    python3 scripts/wasm_bundle.py build BUNDLE
"""

from __future__ import annotations

import hashlib
import subprocess
import sys
import tomllib
from os.path import normpath, realpath
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

# bundle: (crate, cargo profile, npm package, npm script, outputs)
BUNDLES = {
    "web": ("sparq-wasm", "release-wasm", "js", "build:wasm", ("js/wasm", "crates/sparq-wasm/pkg")),
    "lean": ("sparq-wasm", "release-wasm", "js", "build:wasm:lean", ("js/wasm",)),
    "node": ("sparq-wasm", "release-wasm", "js", "build:wasm:node", ("js/wasm-node",)),
    "dl": ("sparq-dl-wasm", "release-wasm", "js", "build:wasm:dl", ("js/wasm-dl",)),
    "reason": ("sparq-reason-wasm", "release-wasm", "js", "build:reason-wasm", ("crates/sparq-reason-wasm/pkg",)),
    "rsp": ("sparq-rsp-wasm", "release-wasm", "js", "build:rsp-wasm", ("crates/sparq-rsp-wasm/pkg",)),
    "text": ("sparq-text-wasm", "release-wasm", "js", "build:text-wasm", ("crates/sparq-text-wasm/pkg",)),
    "fedplan": ("sparq-fedplan-wasm", "release-wasm", "js", "build:fedplan-wasm", ("crates/sparq-fedplan-wasm/pkg",)),
    "fedclient": ("sparq-fedclient-wasm", "release-wasm", "js", "build:fedclient-wasm", ("crates/sparq-fedclient-wasm/pkg",)),
    "prov": ("sparq-prov-wasm", "release-wasm", "js", "build:prov-wasm", ("crates/sparq-prov-wasm/pkg",)),
    "forms": ("sparq-forms-wasm", "release-wasm", "js", "build:forms-wasm", ("crates/sparq-forms-wasm/pkg",)),
    "geo": ("sparq-geo-wasm", "release-wasm", "js", "build:geo-wasm", ("crates/sparq-geo-wasm/pkg",)),
    "vectors": ("sparq-vectors-wasm", "release-wasm", "js", "build:vectors-wasm", ("crates/sparq-vectors-wasm/pkg",)),
    "policy": ("sparq-policy-wasm", "release-wasm", "js", "build:policy-wasm", ("crates/sparq-policy-wasm/pkg",)),
    "eye": ("sparq-reason-wasm", "release", "packages/eyereasoner-compat", "build:wasm", ("packages/eyereasoner-compat/wasm",)),
    "python": ("sparq-py", "python-release", "js", "build:python-wheel", ("crates/sparq-py/pyodide",)),
    "lws": ("sparq-lws-wasm", "release-wasm", "packages/solid-server", "build:lws-wasm", ("packages/solid-server/wasm",)),
}

# Where cargo's dep-info lies under target/, if not where wasm-pack's builds have it.
DEP_INFO = {"python": "wasm32-unknown-emscripten/python-release/sparq.d"}

# What every bundle's build reads besides its crates and its npm package's scripts.
RECIPE = (
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    ".cargo/config.toml",
    ".github/actions/wasm-bundle",
    "scripts/wasm_bundle.py",
)


def closure(root: Path, crate: str) -> list[str]:
    """The directories of `crate` and of every path dependency cargo may build with it."""
    workspace = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    shared = workspace["workspace"].get("dependencies", {})
    # A patch replaces a registry crate anywhere in the graph, so no manifest names it.
    todo = [f"crates/{crate}"] + [
        normpath(dep["path"])
        for patches in workspace.get("patch", {}).values()
        for dep in patches.values()
        if "path" in dep
    ]
    seen: set[str] = set()
    while todo:
        here = todo.pop()
        if here in seen:
            continue
        seen.add(here)
        manifest = tomllib.loads((root / here / "Cargo.toml").read_text(encoding="utf-8"))
        for table in (manifest, *manifest.get("target", {}).values()):
            for kind in ("dependencies", "build-dependencies"):
                for name, dep in table.get(kind, {}).items():
                    if not isinstance(dep, dict):
                        continue
                    base = here
                    if dep.get("workspace"):
                        dep, base = shared[name], "."
                    if isinstance(dep, dict) and "path" in dep:
                        todo.append(normpath(f"{base}/{dep['path']}"))
    return sorted(seen)


def inputs(root: Path, bundle: str) -> list[str]:
    crate, _, package, _, _ = BUNDLES[bundle]
    recipe = [*RECIPE, f"{package}/package.json"]
    if bundle == "python":
        recipe.append(".github/requirements/python-pyodide.txt")
    if (root / package / "scripts").exists():
        recipe.append(f"{package}/scripts")
    return closure(root, crate) + recipe


def covers(path: str, name: str) -> bool:
    return name == path or name.startswith(path + "/")


def key(root: Path, bundle: str) -> str:
    """Hash of git's own content ids. An input that is not committed is an error, not a gap."""
    paths = inputs(root, bundle)
    listed = subprocess.run(
        ["git", "-C", root, "ls-files", "-s", "--", *paths], check=True, capture_output=True, text=True
    ).stdout
    committed = [line.split("\t")[1] for line in listed.splitlines()]
    for path in paths:
        if not any(covers(path, name) for name in committed):
            raise SystemExit(f"wasm-bundle: {path} has no committed content to key on")
    return f"wasm-bundle-{bundle}-{hashlib.sha256((bundle + listed).encode()).hexdigest()}"


def uncovered(root: Path, bundle: str, dep_info: str) -> list[str]:
    """Repository files in cargo's dep-info that the key does not cover."""
    covered = inputs(root, bundle)
    read = set()
    for line in dep_info.splitlines():
        for name in line.partition(": ")[2].replace("\\ ", "\0").split():
            # cargo writes an include as the source spelled it, so `..` can leave a crate.
            path = Path(realpath(name.replace("\0", " ")))
            if path.is_relative_to(root) and not path.is_relative_to(root / "target"):
                read.add(path.relative_to(root).as_posix())
    if not read:
        raise SystemExit("wasm-bundle: cargo's dep-info names no repository file")
    return sorted(f for f in read if not any(covers(c, f) for c in covered))


def build(root: Path, bundle: str) -> None:
    crate, profile, package, script, _ = BUNDLES[bundle]
    subprocess.run(["npm", "run", script], cwd=root / package, check=True)
    usual = f"wasm32-unknown-unknown/{profile}/{crate.replace('-', '_')}.d"
    dep_info = root / "target" / DEP_INFO.get(bundle, usual)
    missed = uncovered(root, bundle, dep_info.read_text(encoding="utf-8"))
    if missed:
        raise SystemExit(f"wasm-bundle: the {bundle} key does not cover {', '.join(missed)}")


if __name__ == "__main__":
    command, name = sys.argv[1:]
    if command == "describe":
        print(f"key={key(ROOT, name)}")
        print("paths<<EOF", *BUNDLES[name][4], "EOF", sep="\n")
    elif command == "build":
        build(ROOT, name)
    else:
        raise SystemExit(__doc__)
