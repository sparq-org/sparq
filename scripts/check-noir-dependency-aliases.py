#!/usr/bin/env python3
"""Check the Noir packages of the query compiler: aliases and locked Git commits.

`nargo` selects a Git dependency by tag only. `zk/noir-query/dependencies.lock.json`
records the full commit of every tag, transitive dependencies included. This check
compares the fetched checkouts with it and refuses changed files. Run it before
deriving a verification key.
"""
from pathlib import Path
import json
import subprocess
import tempfile
import argparse
import tomllib
from urllib.parse import urlparse


def check_alias(alias: str, package: Path) -> None:
    modules = {p.stem for p in (package / "src").rglob("*.nr") if p.stem not in {"lib", "main"}}
    if alias in modules:
        raise ValueError(f"dependency alias {alias!r} equals a nested module in {package}")


def git(checkout: Path, *arguments: str) -> str:
    return subprocess.run(["git", "-C", str(checkout), *arguments], check=True,
                          capture_output=True, text=True).stdout.strip()


def check_lock(lock: dict, url: str, tag: str, checkout: Path) -> None:
    entry = lock.get(url)
    if entry is None or entry["tag"] != tag:
        raise ValueError(f"dependency is not locked: {url} {tag}")
    if git(checkout, "rev-parse", "HEAD") != entry["commit"]:
        raise ValueError(f"dependency commit differs from the lock: {url} {tag}")
    if git(checkout, "status", "--porcelain", "--untracked-files=all"):
        raise ValueError(f"dependency checkout has changed files: {checkout}")


def check(root: Path, cache: Path | None = None) -> None:
    cache = cache if cache is not None else Path.home() / "nargo"
    pending = [root / "zk/noir-query/core"]
    pending.extend(p.parent for p in (root / "zk/noir-query/fixtures").rglob("Nargo.toml"))
    seen = set()
    lock = json.loads((root / "zk/noir-query/dependencies.lock.json").read_text())
    used = set()
    while pending:
        package = pending.pop().resolve()
        if package in seen:
            continue
        seen.add(package)
        manifest = tomllib.loads((package / "Nargo.toml").read_text())
        for alias, dep in manifest.get("dependencies", {}).items():
            if "path" in dep:
                target = (package / dep["path"]).resolve()
            else:
                url = urlparse(dep["git"])
                revision = dep.get("tag", dep.get("rev"))
                if revision is None:
                    raise ValueError(f"dependency has no pinned revision: {alias}")
                checkout = cache / url.netloc / url.path.strip("/") / revision
                if not checkout.is_dir():
                    raise ValueError(f"load dependencies with pinned nargo first: {checkout}")
                if dep["git"] not in used:
                    check_lock(lock, dep["git"], revision, checkout)
                elif lock[dep["git"]]["tag"] != revision:
                    raise ValueError(f"dependency has two versions: {dep['git']}")
                used.add(dep["git"])
                target = checkout / dep.get("directory", "")
            if not (target / "src").is_dir():
                raise ValueError(f"load dependencies with pinned nargo first: {target}")
            check_alias(alias, target)
            pending.append(target)
    if unused := sorted(set(lock) - used):
        raise ValueError(f"lock entries are unused: {unused}")


def self_test() -> None:
    with tempfile.TemporaryDirectory() as temporary:
        package = Path(temporary)
        (package / "src").mkdir()
        (package / "src/inner.nr").write_text("pub fn value() -> Field { 1 }\n")
        check_alias("outer", package)
        try:
            check_alias("inner", package)
        except ValueError:
            pass
        else:
            raise AssertionError("nested module alias was accepted")

        root = package / "project"
        core = root / "zk/noir-query/core"
        core.mkdir(parents=True)
        (core / "Nargo.toml").write_text(
            '[dependencies]\nouter={git="https://example.invalid/library",rev="snapshot"}\n'
        )
        git_package = package / "cache/example.invalid/library/snapshot"
        lock = root / "zk/noir-query/dependencies.lock.json"

        def commit() -> None:
            """Commit the library and lock the new commit."""
            git(git_package, "add", "-A")
            git(git_package, "-c", "user.name=test", "-c", "user.email=test@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "-qm", "library")
            lock.write_text(json.dumps({"https://example.invalid/library": {
                "tag": "snapshot", "commit": git(git_package, "rev-parse", "HEAD")}}))

        def refused(message: str) -> None:
            try:
                check(root, package / "cache")
            except ValueError as error:
                assert message in str(error), error
            else:
                raise AssertionError(f"accepted: {message}")
        (git_package / "src").mkdir(parents=True)
        (git_package / "src/lib.nr").write_text("pub fn value() -> Field { 1 }\n")
        (git_package / "Nargo.toml").write_text('[dependencies]\ninner={path="../nested"}\n')
        git(git_package, "init", "-q")
        commit()
        nested = git_package.parent / "nested"
        (nested / "src").mkdir(parents=True)
        (nested / "src/inner.nr").write_text("pub fn value() -> Field { 1 }\n")
        (nested / "Nargo.toml").write_text("[dependencies]\n")
        refused("alias 'inner'")
        (git_package / "Nargo.toml").write_text('[dependencies]\nlocal={path="../nested"}\n')
        refused("changed files")
        commit()
        check(root, package / "cache")

        locked = json.loads(lock.read_text())
        entry = locked["https://example.invalid/library"]
        lock.write_text(json.dumps({"https://example.invalid/library": {**entry, "commit": "0" * 40}}))
        refused("differs from the lock")
        lock.write_text(json.dumps({"https://example.invalid/library": {**entry, "tag": "other"}}))
        refused("not locked")
        lock.write_text(json.dumps({**locked, "https://example.invalid/other": entry}))
        refused("unused")

if __name__ == "__main__":
    argparse.ArgumentParser().parse_args()
    self_test()
    check(Path(__file__).resolve().parents[1])
    print("Noir dependencies match their lock, and aliases differ from nested module names.")
