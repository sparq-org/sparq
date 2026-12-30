"""Find the shipped inputs and edit only version records owned by the release."""

from __future__ import annotations

import importlib
import importlib.util
import io
import json
import posixpath
import re
import subprocess
import tarfile
import tempfile
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path

import tomllib
from workspace_members import workspace_members

guard = importlib.import_module("release-interval-guard")
ROOT = Path(__file__).resolve().parents[2]
NATIVE = "zk/native-composition/Cargo.lock"
SUPPORT = "zk/native-composition/vendor-support/wasmer"
DELTA = f"{SUPPORT}/lock-delta.json"
PIN = "zk/sparql-evaluator/fixtures/answers-authrdf-pin.json"
INPUT_NAMES = {
    "Cargo.toml",
    "Cargo.lock",
    "package.json",
    "package-lock.json",
    "tauri.conf.json",
    "pyproject.toml",
    "Dockerfile",
}
INPUT_FILES = {
    "README.md",
    "docs/release.md",
    "CHANGELOG.md",
    "release-plz.toml",
    PIN,
    DELTA,
    f"{SUPPORT}/chain-root.Cargo.lock",
    ".github/workflows/build-matrix.yml",
    ".github/workflows/release.yml",
    ".github/workflows/publish.yml",
}


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args]).decode().rstrip("\n")


@contextmanager
def snapshot(repo: Path, commit: str):
    """Read only release inputs from Git. The working copy may already be prepared."""
    paths = git(repo, "ls-tree", "-rz", "--name-only", commit).split("\0")
    wanted = [p for p in paths if p in INPUT_FILES or Path(p).name in INPUT_NAMES]
    if "Cargo.toml" not in wanted:
        raise ValueError("missing Cargo.toml")
    archive = subprocess.check_output(
        ["git", "-C", str(repo), "--literal-pathspecs", "archive", "--format=tar", commit, "--", *wanted]
    )
    with tempfile.TemporaryDirectory(prefix="release-inputs-") as tmp:
        root = Path(tmp)
        with tarfile.open(fileobj=io.BytesIO(archive)) as stream:
            for entry in stream:
                if entry.isdir():
                    continue
                if entry.name not in wanted or not entry.isfile():
                    raise ValueError(f"{entry.name}: expected a regular release input")
                path = root / entry.name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(stream.extractfile(entry).read())
        for p in wanted:
            if not (root / p).is_file():
                raise ValueError(f"missing tracked input: {p}")
        yield root


def unique(items):
    result = {}
    for k, v in items:
        if k in result:
            raise ValueError(f"duplicate JSON key {k!r}")
        result[k] = v
    return result


def load_json(text):
    return json.loads(text, object_pairs_hook=unique)


def formatted(data):
    return (json.dumps(data, ensure_ascii=False, indent=2) + "\n").encode()


def checked_pin(data: bytes) -> bytes:
    try:
        pin = load_json(data)
    except ValueError as error:
        raise ValueError(f"{PIN}: {error}") from error
    if not isinstance(pin, dict) or set(pin) != {"sha256", "image_id"}:
        raise ValueError(f"{PIN}: expected just sha256 and image_id")
    for key, count, bits in (("sha256", 32, 8), ("image_id", 8, 32)):
        values = pin[key]
        if (
            not isinstance(values, list)
            or len(values) != count
            or not all(type(n) is int and 0 <= n < 2**bits for n in values)
        ):
            raise ValueError(f"{PIN}: {key} must contain {count} unsigned {bits}-bit integers")
    return formatted({"sha256": pin["sha256"], "image_id": pin["image_id"]})


def wasmer_delta(source: Path, candidate: bytes) -> bytes:
    # Execute only the verifier beside this script, never code from a proposed branch.
    spec = importlib.util.spec_from_file_location("wasmer_verify", ROOT / SUPPORT / "verify.py")
    verify = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(verify)
    root = (source / SUPPORT / "chain-root.Cargo.lock").read_bytes()
    record = load_json((source / DELTA).read_bytes())
    if verify.sha(root) != verify.CHAIN_ROOT_LOCK_SHA256 or record["chain_root_lock_sha256"] != verify.sha(
        root
    ):
        raise ValueError(f"{DELTA}: lock chain root differs")
    record["candidate_lock_sha256"] = verify.sha(candidate)
    record["since_chain_root"] = verify.lock_delta(root, candidate)
    return formatted(record)


def relative(directory, path):
    return posixpath.normpath(posixpath.join(directory, path))


def dependencies(manifest, dev=False):
    for is_dev, table in guard._dep_tables(manifest):
        if dev or not is_dev:
            yield from table.items()
    yield from manifest.get("workspace", {}).get("dependencies", {}).items()


@dataclass(frozen=True)
class Inputs:
    version: str
    crates: dict[str, str]  # release-versioned path -> crate name
    npm: dict[str, str]  # lockstep workspace path -> package name
    python: set[str]
    tauri: set[str]
    published: set[str]
    publishable_crates: set[str]
    nested: tuple[str, ...] = ()


def manifest(root: Path, path: Path):
    try:
        return load_json(path.read_bytes()) if path.suffix == ".json" else tomllib.loads(path.read_text())
    except ValueError as error:
        raise ValueError(f"{path.relative_to(root)}: {error}") from error


def discover(root: Path) -> Inputs:
    """Read the same publish set as the interval guard, plus the other release products."""
    manifests = {p.parent.relative_to(root).as_posix(): manifest(root, p) for p in root.rglob("Cargo.toml")}
    public = guard.publishable_crates(root)
    workspace = manifests["."]["workspace"]
    version = workspace["package"]["version"]
    published = {c.path.relative_to(root).as_posix() for c in public}
    tauri = {p.parent.relative_to(root).as_posix() for p in root.rglob("tauri.conf.json")}
    python = {
        p.parent.relative_to(root).as_posix()
        for p in root.rglob("pyproject.toml")
        if "maturin" in manifest(root, p).get("tool", {})
    }
    crates = {}
    for directory in set(workspace_members(root, workspace)) | tauri:
        package = manifests[directory]["package"]
        if package["version"] == {"workspace": True} or directory in published | tauri | python:
            crates[directory] = package["name"]

    # A private desktop frontend shares the installer's version. Other private
    # workspaces and the separately versioned packages outside npm workspaces do not.
    desktop = set()
    for directory in tauri:
        config = manifest(root, root / directory / "tauri.conf.json")
        dist = config["build"]["frontendDist"]
        desktop.add(posixpath.dirname(relative(directory, dist)))
    members = {}
    if (root / "package.json").exists():
        patterns = manifest(root, root / "package.json").get("workspaces", [])
        if isinstance(patterns, dict):
            patterns = patterns["packages"]
        for pattern in patterns:
            for p in root.glob(pattern + "/package.json"):
                members[p.parent.relative_to(root).as_posix()] = manifest(root, p)
    npm = {d: package["name"] for d, package in members.items() if not package.get("private") or d in desktop}
    # A package below js/ with its own manifest outside the workspaces is
    # independent. Its changes do not break the enclosing npm package.
    nested = tuple(
        p.parent.relative_to(root).as_posix() + "/"
        for d in npm
        for p in (root / d).rglob("package.json")
        if p.parent.relative_to(root).as_posix() not in npm
    )
    if not desktop <= npm.keys():
        raise ValueError("package.json: missing desktop workspace")
    own = published | python | {d for d in npm if not members[d].get("private")}
    return Inputs(version, crates, npm, python, tauri, own, published, nested)


def records(path: str, data, inputs: Inputs, *, marked=False):
    """Yield (container, key, prefix) for release-owned records, including lock references."""
    directory, name = posixpath.split(path)
    if name == "Cargo.toml":
        if not directory:
            yield data["workspace"]["package"], "version", ""
        if directory in inputs.crates and data["package"]["version"] != {"workspace": True}:
            yield data["package"], "version", ""
        for _, spec in dependencies(data, dev=True):
            if (
                isinstance(spec, dict)
                and "path" in spec
                and "version" in spec
                and relative(directory, spec["path"]) in inputs.crates
            ):
                yield spec, "version", ""
    elif name == "Cargo.lock":
        names = set(inputs.crates.values())

        # An independent lock can use a registry crate with the same name,
        # or resolve it alongside a different local version. Match the
        # source-less package in this lock before changing a dependency edge.
        def unmarked(value):
            return re.sub(r"-sparq[0-9]+$", "", value) if marked else value

        local = {
            (row["name"], unmarked(row["version"]))
            for row in data["package"]
            if row["name"] in names and "source" not in row
        }
        for package in data["package"]:
            if package["name"] in names and "source" not in package:
                yield package, "version", ""
            deps = package.get("dependencies", [])
            for index, dep in enumerate(deps):
                parts = dep.split()
                if len(parts) == 2 and (parts[0], unmarked(parts[1])) in local:
                    yield deps, index, parts[0] + " "
    elif name == "pyproject.toml" and directory in inputs.python:
        project = data["project"]
        if "version" not in project.get("dynamic", []):
            yield project, "version", ""
    elif name == "tauri.conf.json" and directory in inputs.tauri:
        yield data, "version", ""
    elif name in ("package.json", "package-lock.json"):
        npm_names = set(inputs.npm.values())
        if name == "package.json":
            if directory in inputs.npm:
                yield data, "version", ""
            packages = [data]
        else:
            # Only local workspace entries describe requirements we own.
            # Installed packages retain the dependency ranges they published.
            packages = [
                row for key, row in data.get("packages", {}).items() if "node_modules" not in key.split("/")
            ]
            if not directory:
                for d, package in inputs.npm.items():
                    locked = data["packages"][d]
                    if locked.get("name", package) != package:
                        raise ValueError(f"wrong workspace package at {d}")
                    yield locked, "version", ""
            elif directory in inputs.npm:
                yield data, "version", ""
                yield data["packages"][""], "version", ""
        # Respect external ranges and independently versioned (pre)releases.
        requirement = re.compile(
            r"(?:workspace:)?[~^=]?" + re.escape(inputs.version) + (r"-sparq[0-9]+" if marked else "")
        )
        for package in packages:
            for category in ("dependencies", "optionalDependencies", "devDependencies", "peerDependencies"):
                for dependency, req in package.get(category, {}).items():
                    if (
                        isinstance(req, str)
                        and requirement.fullmatch(req)
                        and (
                            dependency in npm_names
                            or any(dependency.startswith(n + "-native-") for n in npm_names)
                        )
                    ):
                        yield package[category], dependency, req[: req.index(inputs.version)]


def update_records(path: str, content: bytes, inputs: Inputs, version: str) -> bytes:
    """Edit in place without reformatting TOML, JSON, comments or unrelated values.

    Give every occurrence of the old number a distinct suffix in a *scratch*
    parse. Only locations selected structurally by records() get written. Check
    the final parse against an independent edit of the original object, so even
    an unrecognised spelling cannot silently leave the old number in a record.
    """
    old = inputs.version
    parse = load_json if path.endswith(".json") else tomllib.loads
    text = content.decode()
    expected = parse(text)
    changes = list(records(path, expected, inputs))
    if not changes:
        return content
    versions = {old}
    for obj, key, prefix in changes:
        value = obj[key]
        if value.startswith(("~", "^", "=")):
            prefix = value[0]
        previous = value.removeprefix(prefix)
        # A late merge can bring an older registry requirement back alongside
        # the correct path (e.g. sparq-text's optional sparq-algos edge).
        if path.endswith("Cargo.toml") and "path" in obj and re.fullmatch(r"\d+\.\d+\.\d+", previous):
            versions.add(previous)
        elif value != prefix + old:
            raise ValueError(f"expected {prefix + old!r}, found {value!r}")
        obj[key] = prefix + version
    # Offset suffixes let us preserve arbitrary formatting even on a single
    # line containing several identical numbers (e.g. a compact package lock).
    number = re.compile("|".join(map(re.escape, sorted(versions, key=len, reverse=True))))
    tagged = parse(number.sub(lambda m: f"{m[0]}-sparq{m.start()}", text))
    selected = set()
    for obj, key, _ in records(path, tagged, inputs, marked=True):
        match = re.search(r"-sparq(\d+)$", obj[key])
        if match:
            selected.add(int(match[1]))
    changed = number.sub(lambda m: version if m.start() in selected else m[0], text)
    if parse(changed) != expected:
        raise ValueError(f"stale or ambiguous first-party record for {old}")
    return changed.encode()


def install_block(text, old, version, packages, crates):
    opening, closing = "<!-- ANCHOR: release-install -->", "<!-- ANCHOR_END: release-install -->"
    if text.count(opening) != 1 or text.count(closing) != 1:
        raise ValueError("README.md: expected one release-install block")
    before, block = text.split(opening)
    block, after = block.split(closing)
    # Keep registry history and coincidentally numbered third-party examples
    # verbatim. An unchanged distribution can still be at an earlier version.
    changed = re.sub(r"(?<=v)" + re.escape(old) + r"(?=`? release\b)", version, block)
    names = "|".join(map(re.escape, sorted(set(packages) | set(crates))))
    commands = re.compile(r"(?<![\w/-])(" + names + r")(@|==| --version )\d+\.\d+\.\d+(?![\d.])")
    changed = commands.sub(lambda m: m[1] + m[2] + packages.get(m[1], version), changed)
    if block == changed:
        raise ValueError(f"README.md: no release-install version {old}")
    return before + opening + changed + closing + after


def edits(root: Path, inputs: Inputs, version: str, packages: dict) -> dict[str, bytes]:
    changes = {}
    for file in sorted(root.rglob("*")):
        if file.name not in INPUT_NAMES or file.name == "Dockerfile":
            continue
        path = file.relative_to(root).as_posix()
        original = file.read_bytes()
        try:
            edited = update_records(path, original, inputs, version)
            # Audit the actual output even when the editor returned no diff
            # for an entire manifest. No changes have been installed yet.
            parse = load_json if path.endswith(".json") else tomllib.loads
            for obj, key, prefix in records(path, parse(edited.decode()), inputs):
                if obj[key].removeprefix(prefix).lstrip("~^=") != version:
                    raise ValueError(f"stale first-party record {obj[key]!r}, expected {version}")
        except (ValueError, TypeError, KeyError) as error:
            raise ValueError(f"{path}: {error}") from error
        if original != edited:
            changes[path] = edited
    if NATIVE in changes:
        changes[DELTA] = wasmer_delta(root, changes[NATIVE])
    changes["README.md"] = install_block(
        (root / "README.md").read_text(), inputs.version, version, packages, inputs.crates.values()
    ).encode()
    return changes
