"""Project a Cargo.lock onto the normal and build edges of one release recipe.

Read tracked manifests and locks only. A workspace-wide metadata resolve would
unify features with unrelated members and their tests. For registry crates the
lock records the union of their transitive edges, so include all those edges
conservatively. The local feature graph decides which registry roots to use.
"""

from __future__ import annotations

import re
from collections import defaultdict
from pathlib import Path

import tomllib
from workspace_members import workspace_members

from lib.release_files import relative


def expanded(definitions, initial):
    """Cargo feature aliases, optional deps and strong/weak feature forwarding."""
    seen, active = set(), set()
    forwarded = defaultdict(set)
    pending = list(initial)
    while pending:
        feature = pending.pop()
        if feature in seen:
            continue
        seen.add(feature)
        if feature.startswith("dep:"):
            active.add(feature[4:])
        elif "/" in feature:
            dep, value = feature.split("/", 1)
            if not dep.endswith("?"):
                active.add(dep)
            forwarded[dep.rstrip("?")].add(value)
        elif feature in definitions:
            pending.extend(definitions[feature])
        elif feature != "default":
            active.add(feature)  # implicit feature for an optional dependency
    return active, forwarded, seen


def targets(manifest, wasm):
    yield "", manifest
    for cfg, table in manifest.get("target", {}).items():
        # Native archives and wheels span several platforms. Keep the union
        # for compound/unknown predicates instead of guessing a host triple.
        expr = cfg.replace(" ", "")
        if expr == 'cfg(target_arch="wasm32")' and not wasm:
            continue
        if expr == 'cfg(not(target_arch="wasm32"))' and wasm:
            continue
        yield cfg, table


def options(spec):
    return {"version": spec} if isinstance(spec, str) else spec


def features(command):
    selected = set()
    for group in re.findall(r"""(?:--features[= ]+|-F *)(["'][\w, ?/-]+["']|[\w,?/-]+)""", command):
        selected.update(re.findall(r"[\w?/-]+", group))
    if "--no-default-features" not in command:
        selected.add("default")
    return selected


class Lock:
    """Resolve each edge against its parent's locked list, including duplicate names."""

    def __init__(self, path):
        self.path = path
        self.packages = defaultdict(list)
        for package in tomllib.loads(path.read_text())["package"]:
            self.packages[package["name"]].append(package)

    def find(self, reference):
        name, *more = reference.split()
        rows = [
            row
            for row in self.packages[name]
            if not more
            or (row["version"] == more[0] and (len(more) == 1 or row.get("source") == more[1][1:-1]))
        ]
        if len(rows) != 1:
            raise ValueError(f"{self.path.name}: unresolved dependency {reference}")
        return rows[0]

    def edges(self, crate, name):
        parents = [p for p in self.packages[crate] if "source" not in p]
        if len(parents) != 1:
            raise ValueError(f"{self.path.name}: missing {crate}")
        edges = [ref for ref in parents[0].get("dependencies", []) if ref.split()[0] == name]
        if not edges:
            raise ValueError(f"{self.path.name}: {crate} has no edge to {name}")
        return edges


class Cargo:
    def __init__(self, root: Path):
        self.root = root
        self.manifests = {
            p.parent.relative_to(root).as_posix(): tomllib.loads(p.read_text())
            for p in root.rglob("Cargo.toml")
        }
        self.work = self.manifests["."]
        self.workspace = self.work["workspace"]
        self.members = {
            self.manifests[d]["package"]["name"]: d for d in workspace_members(root, self.workspace)
        }
        self.locks = {}

    def dependencies(self, directory, selected, wasm):
        data = self.manifests[directory]
        active, forwarded, _ = expanded(data.get("features", {}), selected)
        for cfg, tables in targets(data, wasm):
            for kind in ("dependencies", "build-dependencies"):
                for alias, value in tables.get(kind, {}).items():
                    base, dep = directory, options(value)
                    if dep.get("workspace"):
                        base = "."
                        parent = options(self.workspace["dependencies"][alias])
                        dep = {
                            **parent,
                            **dep,
                            "features": [*parent.get("features", []), *dep.get("features", [])],
                        }
                    if dep.get("optional") and alias not in active:
                        continue
                    flags = set(dep.get("features", [])) | forwarded[alias]
                    if dep.get("default-features", True):
                        flags.add("default")
                    child = relative(base, dep["path"]) if "path" in dep else None
                    name = dep.get("package", alias)
                    # The release number on a path edge is bookkeeping, just
                    # like the package's own version. Registry requirements count.
                    recipe = {k: v for k, v in dep.items() if not (child and k == "version")}
                    yield (cfg, kind, alias), recipe, name, child, flags

    def project(self, product, directory, command="", *, wasm=False, profile="release"):
        """Accumulate the files, selected manifests and lock slice of one build."""
        workspace = directory if "workspace" in self.manifests[directory] else "."
        context = self.manifests[workspace]
        lock_path = relative(workspace, "Cargo.lock")
        root_manifest = relative(workspace, "Cargo.toml")
        profiles = context.get("profile", {})
        product.record(root_manifest, profile, profiles.get(profile, {}))
        if profile != "release":
            product.record(root_manifest, "release", profiles.get("release", {}))
        product.record(
            "Cargo.toml",
            "workspace",
            {k: v for k, v in self.workspace.get("package", {}).items() if k != "version"},
        )
        product.sources(".cargo")
        for path in ("rust-toolchain", "rust-toolchain.toml"):
            product.file(path)
        patches = context.get("patch", {}).get("crates-io", {})
        selected, processed = defaultdict(set), {}
        locked, external = set(), []
        selected[directory].update(features(command))
        pending = [directory]
        if lock_path not in self.locks:
            self.locks[lock_path] = Lock(self.root / lock_path)
        lock = self.locks[lock_path]
        while pending or external:
            if external:
                ref = external.pop()
                if ref in locked:
                    continue
                locked.add(ref)
                row = lock.find(ref)
                if "source" not in row:
                    # A patched dependency can itself be reached through a
                    # registry crate, with feature flags absent from Cargo.lock.
                    path = relative(workspace, patches[row["name"]]["path"])
                    selected[path].update(self.manifests[path].get("features", {}))
                    pending.append(path)
                    continue
                key = (row["name"], row["version"], row["source"])
                product.record(lock_path, key, row.get("checksum"))
                external.extend(row.get("dependencies", []))
                continue

            path = pending.pop()
            flags = selected[path]
            if processed.get(path) == flags:
                continue
            processed[path] = flags.copy()
            manifest = self.manifests[path]
            package = manifest["package"]
            crate = package["name"]
            key = relative(path, "Cargo.toml")
            product.sources(path)
            product.record(
                key,
                directory,
                {
                    "package": {k: v for k, v in package.items() if k != "version"},
                    "features": sorted(expanded(manifest.get("features", {}), flags)[2]),
                    "targets": {k: manifest[k] for k in ("lib", "bin", "lints") if k in manifest},
                },
            )
            for edge, recipe, name, child, requested in self.dependencies(path, flags, wasm):
                product.record(key, (directory, *edge), [recipe, sorted(requested)])
                if not child:
                    refs = lock.edges(crate, name)
                    if name in patches and any("source" not in lock.find(r) for r in refs):
                        child = relative(workspace, patches[name]["path"])
                    external.extend(r for r in refs if "source" in lock.find(r))
                if child:
                    selected[child].update(requested)
                    pending.append(child)
