#!/usr/bin/env python3
"""Compare shipped content at immutable commits, without checking out or building either.

Print a fingerprint per deliverable. The keys within each fingerprint are paths
so release_prepare can also attribute a difference to the commits that made it.
An unknown fingerprint never compares equal, even to another unknown one.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import posixpath
import re
import subprocess
import sys
from collections import defaultdict
from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path

import tomllib

sys.path.insert(0, str(Path(__file__).resolve().parent))
from lib.release_cargo import Cargo
from lib.release_files import (
    discover,
    git,
    guard,
    load_json,
    relative,
    snapshot,
)

IMAGE = "ghcr.io/sparq-org/sparq-server"
CLI = "CLI archives"
DESKTOP = "desktop archives"
MATRIX = ".github/workflows/build-matrix.yml"
RELEASE = ".github/workflows/release.yml"
PUBLISH = ".github/workflows/publish.yml"
MANIFESTS = {
    "Cargo.toml",
    "Cargo.lock",
    "package.json",
    "package-lock.json",
    "tauri.conf.json",
    "pyproject.toml",
}
EXCLUDED = {
    ".github",
    "test",
    "tests",
    "__tests__",
    "test-support",
    "bench",
    "benches",
    "benchmark",
    "benchmarks",
    "examples",
    "example",
    "docs",
    "e2e",
    "fixtures",
}
TOOLING = {
    "typescript",
    "esbuild",
    "cross-env",
    "tailwindcss",
    "tw-animate-css",
    "@rdfjs/types",
    "@tailwindcss/postcss",
}


def source(path):
    parts = path.split("/")
    name = parts[-1]
    return (
        not EXCLUDED.intersection(parts)
        and name not in MANIFESTS
        and not name.lower().endswith((".md", ".markdown"))
        and not re.search(r"^(?:tests?|test_.+|.*[._](?:test|spec|tests))\.", name)
        and name not in {".gitignore", "tsconfig.conformance.json"}
    )


def digest(value):
    data = json.dumps(value, sort_keys=True, separators=(",", ":"), default=str)
    return hashlib.sha256(data.encode()).hexdigest()


@dataclass(frozen=True)
class Fingerprint:
    value: str | None
    paths: dict[str, str]
    error: str = ""

    def differs(self, old):
        return old is None or not self.value or self.value != old.value


class Product:
    def __init__(self, tree):
        self.tree = tree
        self.inputs = defaultdict(dict)
        self.directories = set()

    def record(self, path, key, value):
        self.inputs[path][str(key)] = value

    def file(self, path):
        if path in self.tree:
            self.record(path, "blob", self.tree[path])

    def sources(self, directory, exclude=()):
        if directory in self.directories:
            return
        self.directories.add(directory)
        prefix = directory + "/"
        for path in self.tree:
            if path.startswith(prefix) and not path.startswith(exclude) and source(path):
                self.file(path)

    def fingerprint(self):
        if not self.inputs:
            raise ValueError("empty deliverable")
        paths = {p: digest(values) for p, values in self.inputs.items()}
        return Fingerprint(digest(paths), paths)


def npm_closure(product, directory, package, lock, siblings):
    """Resolve a workspace's runtime and build tools using npm's nested/hoisted layout."""
    pending = []
    seen = set()

    def edges(parent, row):
        for category in ("dependencies", "optionalDependencies", "peerDependencies"):
            for name in row.get(category, {}):
                if name not in siblings:
                    pending.append((parent, name, category != "dependencies"))

    edges(directory, package)
    for name in package.get("devDependencies", {}):
        if name in TOOLING or name.startswith("@types/"):
            pending.append((directory, name, False))
    while pending:
        parent, name, optional = pending.pop()
        while True:
            key = relative(parent, "node_modules/" + name)
            if key in lock or not parent:
                break
            parent = posixpath.dirname(parent)
        if key in seen or (optional and key not in lock):
            continue
        row = lock[key]
        seen.add(key)
        product.record("package-lock.json", key, [row["version"], row.get("integrity")])
        edges(key, row)


def commands(scripts, entry):
    """Follow only scripts reachable from the package build/prepack entry point."""
    pending = [entry]
    seen = set()
    while pending:
        key = pending.pop()
        if key in seen or key not in scripts:
            continue
        seen.add(key)
        command = scripts[key]
        yield key, command
        pending.extend(re.findall(r"\bnpm run ([\w:.-]+)", command))
        pending.extend(["pre" + key, "post" + key])


def wasm(product, cargo, directory, command):
    for match in re.finditer(r"\bwasm-pack build ([./\w-]+)([^&;|]*)", command):
        path = relative(directory, match[1])
        profile = re.search(r"--profile +([\w-]+)", match[2])
        cargo.project(product, path, match[2], wasm=True, profile=profile[1] if profile else "release")


class Recipes:
    def __init__(self, root, tree):
        self.root = root
        self.tree = tree
        self.inputs = discover(root)
        self.cargo = Cargo(root)
        self.packages = {d: load_json((root / d / "package.json").read_bytes()) for d in self.inputs.npm}
        self.public = {p["name"] for p in self.packages.values() if not p.get("private")}
        npm_lock = root / "package-lock.json"
        self.npm_lock = load_json(npm_lock.read_bytes())["packages"] if npm_lock.exists() else {}
        self.result = {}

    def build(self, name, recipe, *args):
        product = Product(self.tree)
        try:
            recipe(product, *args)
            self.result[name] = product.fingerprint()
        except (KeyError, TypeError, ValueError, OSError) as error:
            self.result[name] = Fingerprint(None, {}, f"unreadable build input: {error}")

    def lines(self, workflow, pattern):
        if (self.root / workflow).exists():
            for line in (self.root / workflow).read_text().splitlines():
                line = line.strip().split(" #", 1)[0]
                if not line.startswith("#") and re.search(pattern, line):
                    yield line

    def build_tools(self, directory):
        """Only recipe settings from the publishing job for this workspace.

        The job's default working directory identifies the package. Keep the
        actual compiler versions, not the runner or unrelated workflow steps.
        """
        path = self.root / PUBLISH
        if not path.exists():
            return []
        for job in re.split(r"^  [\w-]+:\s*$", path.read_text(), flags=re.MULTILINE):
            lines = [line.strip().split(" #", 1)[0] for line in job.splitlines()]
            if f"working-directory: {directory}" in lines:
                return [
                    line
                    for line in lines
                    if line.startswith(
                        ("node-version:", "version:", "tool: wasm-pack@", "RUSTFLAGS:", "WASM_OPT:")
                    )
                ]
        return []

    def binaries(self, product, path):
        if path == MATRIX:
            lines = list(self.lines(path, r"cargo (?:auditable )?build |FLAGS="))
            # Keep the target and CPU, not runner selection or advisory policy.
            for tier in self.lines(path, r"^- \{ tier:"):
                lines.append(" ".join(re.findall(r"(?:target|cpu): *([^,}]+)", tier)))
            product.record(path, "archive builds", lines)
        else:
            product.file(path)
            product.file(".dockerignore")
            lines = list(self.lines(path, r"cargo (?:auditable )?build "))
        found = False
        for line in lines:
            for name in re.findall(r"(?:-p|--package) +([\w-]+)", line):
                self.cargo.project(product, self.cargo.members[name], line)
                found = True
        if not found:
            raise ValueError(f"{path}: missing cargo build recipe")

    def npm(self, product, directory):
        package = self.packages[directory]
        manifest = directory + "/package.json"
        product.sources(directory, self.inputs.nested + (directory + "/zk-shared/",))
        settings = {k: v for k, v in package.items() if k not in ("version", "scripts", "devDependencies")}
        for key in ("dependencies", "peerDependencies", "optionalDependencies"):
            if key in settings:
                settings[key] = {
                    n: ("workspace" if n in self.public else v) for n, v in settings[key].items()
                }
        product.record(manifest, "package", settings)
        if not package.get("private"):
            tools = self.build_tools(directory)
            if tools:
                product.record(PUBLISH, directory, tools)
        scripts = package.get("scripts", {})
        entry = "build:tauri" if package.get("private") else "prepack" if "prepack" in scripts else "build"
        for name, command in commands(scripts, entry):
            product.record(manifest, name, command)
            wasm(product, self.cargo, directory, command)
            for path in re.findall(r"\bcp -R (\.\./[./\w-]+)", command):
                product.sources(relative(directory, path))
        npm_closure(product, directory, package, self.npm_lock, self.public)

    def python(self, product, directory, data):
        manifest = directory + "/pyproject.toml"
        project = data["project"].copy()
        project.pop("version", None)
        product.record(manifest, "wheel", [project, data["build-system"], data["tool"]["maturin"]])
        args = list(self.lines(PUBLISH, r"args: .*--manifest-path " + re.escape(directory) + "/"))
        tools = list(self.lines(PUBLISH, r"^uses: PyO3/maturin-action@|^manylinux:|^target: [\w]+-"))
        product.record(PUBLISH, "wheel", [tools, args])
        build = data["tool"]["maturin"]
        options = " ".join(args)
        if build.get("features"):
            options += " --features " + ",".join(build["features"])
        if build.get("no-default-features"):
            options += " --no-default-features"
        self.cargo.project(product, directory, options, profile="python-release")

    def desktop(self, product, directory):
        path = directory + "/tauri.conf.json"
        config = load_json((self.root / path).read_bytes())
        config.pop("version")
        product.record(path, "tauri", config)
        lines = list(
            self.lines(
                RELEASE,
                r"cargo tauri build |^run: npm run build:wasm$|"
                r"^tool: wasm-pack@|^TAURI_CLI_VERSION:|^node-version:",
            )
        )
        product.record(RELEASE, "desktop", lines)
        self.cargo.project(product, directory, " ".join(lines))
        frontend = posixpath.dirname(relative(directory, config["build"]["frontendDist"]))
        self.npm(product, frontend)
        # The desktop copies the web wasm and imports @sparq/client sources,
        # without bundling the public npm package's TypeScript wrapper.
        product.sources("packages/sparq-client")
        for name, command in commands(self.packages["js"]["scripts"], "build:wasm"):
            product.record("js/package.json", name, command)
            wasm(product, self.cargo, "js", command)
            for path in re.findall(r"\bnode ([\w/.-]+)", command):
                product.file(relative("js", path))

    def all(self):
        for directory, package in self.packages.items():
            if package["name"] in self.public:
                self.build(package["name"], self.npm, directory)
        for directory in self.inputs.python:
            data = tomllib.loads((self.root / directory / "pyproject.toml").read_text())
            self.build(data["project"]["name"], self.python, directory, data)
        if "Dockerfile" in self.tree:
            self.build(IMAGE, self.binaries, "Dockerfile")
        if MATRIX in self.tree:
            self.build(CLI, self.binaries, MATRIX)
        for directory in self.inputs.tauri:
            self.build(DESKTOP, self.desktop, directory)
        for directory, name in self.inputs.crates.items():
            if directory in self.inputs.publishable_crates:
                self.build("crate:" + name, self.cargo.project, directory)
        return self.result


def project(repo, commit, root):
    tree = {}
    for line in git(repo, "ls-tree", "-rz", commit).split("\0"):
        if line:
            entry, path = line.split("\t", 1)
            tree[path] = entry
    return Recipes(root, tree).all()


@lru_cache(maxsize=12)
def at_commit(repo, sha):
    with snapshot(repo, sha) as root:
        return project(repo, sha, root)


def fingerprints(repo, ref="HEAD"):
    sha = git(repo, "rev-parse", "--verify", "--quiet", "--end-of-options", ref + "^{commit}")
    return at_commit(repo, sha)


def compare(current, old):
    """Names and paths responsible for the net change, including removed inputs."""
    changed, paths = set(), set()
    for name, entry in current.items():
        prior = old.get(name)
        if entry.differs(prior):
            changed.add(name)
            before = prior.paths if prior else {}
            paths.update(p for p in before.keys() | entry.paths.keys() if before.get(p) != entry.paths.get(p))
    return changed, paths


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("commits", nargs="*", default=["HEAD"])
    parser.add_argument("--repo-root", type=Path, default=Path("."))
    args = parser.parse_args(argv)
    try:
        for ref in args.commits:
            table = fingerprints(args.repo_root.resolve(), ref)
            print(
                json.dumps(
                    {ref: {n: entry.value or entry.error for n, entry in table.items()}},
                    sort_keys=True,
                    indent=2,
                )
            )
    except (KeyError, ValueError, OSError, subprocess.CalledProcessError, guard.GuardRefusal) as error:
        print(f"Cannot determine shipped content: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
