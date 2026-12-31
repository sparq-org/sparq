#!/usr/bin/env python3
"""Run dependency gates over the root, exact evaluator, guest and proof-methods workspaces.

Every separately pinned guest, including the canonicalisation regression guest,
has its own workspace and lock. A missing lock fails its gate.

`watch-advisories` also reads the locks of the desktop app, the fuzz targets, the
benchmarks and other small standalone workspaces. The scheduled monitoring run uses
it. A lock that no longer matches its manifests fails there too, because the graph
it describes cannot be checked: run `cargo metadata` on that manifest and commit it.

`locks` checks only that: every lock still fits its manifests. A new dependency of a crate
under crates/ also changes the lock of each workspace that uses the crate by path. ci-fast
runs it when a Cargo.toml or Cargo.lock changes. It reads the crates.io index and the git
dependencies and downloads no crate archive.

`fetch`, `vet` and `deny-integrity` also run on a pull request that changes the dependencies
(docs-quality.yml). They print an `::error` line for each fault, so that scripts/ci-new-failure.sh
can tell a new one from one that main has already, and exit with 2 when they cannot name every
fault.
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parent.parent
MANIFESTS = (
    Path("Cargo.toml"),
    Path("zk/sparql-evaluator/Cargo.toml"),
    Path("zk/sparql-evaluator/methods/guest/Cargo.toml"),
    Path("zk/sparql-evaluator/methods/guest-authrdf/Cargo.toml"),
    Path("zk/sparql-evaluator/methods/guest-canon/Cargo.toml"),
    Path("zk/sparql-evaluator/methods/guest-mpc-input/Cargo.toml"),
    Path("proof-methods/Cargo.toml"),
)
# Checked for advisories only: nothing here is a published crate or a proof guest.
STANDALONE = (
    Path("bench/ac/Cargo.toml"),
    Path("bench/ac/live/Cargo.toml"),
    Path("bench/ac/odre/exporter/Cargo.toml"),
    Path("bench/ac/overhead/Cargo.toml"),
    Path("bench/alloc-track/Cargo.toml"),
    Path("bench/jsonld-context/Cargo.toml"),
    Path("bench/memtier/Cargo.toml"),
    Path("bench/overlay-count/Cargo.toml"),
    Path("bench/parse/Cargo.toml"),
    Path("bench/rsp-window-differential/Cargo.toml"),
    Path("bench/serve-throughput/Cargo.toml"),
    Path("bench/serve/Cargo.toml"),
    Path("bench/service-fed-loopback/Cargo.toml"),
    Path("bench/trust-graph/Cargo.toml"),
    Path("bench/zk-compose/family_curve/Cargo.toml"),
    Path("bench/zk-trace/Cargo.toml"),
    Path("bench/zk/Cargo.toml"),
    Path("examples/Cargo.toml"),
    Path("fuzz/Cargo.toml"),
    Path("gui/src-tauri/Cargo.toml"),
    Path("research/hardware/wgpu-spike/Cargo.toml"),
    Path("site/scripts/vcq-vectors-gen/Cargo.toml"),
)
# Has its own gates (zk-native-composition.yml); only `locks` reads it here.
NATIVE_COMPOSITION = Path("zk/native-composition/Cargo.toml")
ACTIONS = ("deny-integrity", "deny-advisories", "watch-advisories", "fetch", "vet", "sbom", "sbom-paths", "patch-policy", "locks")
#: Their faults are named one by one.
NAMED = ("fetch", "vet", "deny-integrity")
STALE_LOCK = "cannot update the lock file"
SDK_PATCHES = {
    "ark-crypto-primitives": "0.5.0", "ark-relations": "0.5.1",
    "risc0-build": "3.0.8", "risc0-zkos-v1compat": "2.2.3",
    "risc0-zkvm": "3.2.0", "rzup": "0.6.1",
}


def command(action: str, manifest: Path, root: Path = ROOT) -> list[str]:
    cargo = os.environ.get("CARGO", "cargo")
    path = str(manifest)
    if action in ("deny-integrity", "deny-advisories", "watch-advisories"):
        checks = ["bans", "sources", "licenses"] if action == "deny-integrity" else ["advisories"]
        return [cargo, "deny", "--manifest-path", path, "--config", str(root / "deny.toml"), "--locked", "check", *checks]
    if action == "locks":
        # `--dry-run` would hide the refusal that `--locked` gives for a stale lock.
        return [cargo, "update", "--quiet", "--workspace", "--locked", "--manifest-path", path]
    if action == "fetch":
        return [cargo, "fetch", "--manifest-path", path, "--locked"]
    if action == "vet":
        # Vet's --locked pins imports, not Cargo.lock. Pin both independently.
        return [cargo, "vet", "--manifest-path", path, "--store-path", "supply-chain",
                "--locked", "--frozen", "--cargo-arg=--locked", "--no-minimize-exemptions"]
    if action == "sbom":
        return [cargo, "cyclonedx", "--manifest-path", path, "--all", "--all-features",
                "--target", "all", "--format", "json", "--spec-version", "1.5"]
    raise ValueError(action)


def faults(action: str, output: str) -> list[str]:
    """Each fault that a failed command reports. Empty when some of it cannot be named: then
    nothing shows that main has the same fault."""
    output = re.sub(r"\x1b\[[0-9;]*m", "", output)
    if action in ("fetch", "locks"):
        errors = re.findall(r"(?m)^error\b.*", output)
        if len(errors) == 1 and STALE_LOCK in errors[0]:
            return ["its lock is out of date"]
        return []
    if action == "vet":
        count = re.search(r"(?m)^(\d+) unvetted dependencies:$", output)
        found = re.findall(r"(?m)^  (\S+:\S+) missing (\[.*\])$", output)
        if not count or len(found) != int(count[1]) or re.search(r"(?m)^\s*(ERROR|error)\b", output):
            return []
        return [f"{crate} has no audit record for {criteria}" for crate, criteria in found]
    # A diagnostic starts in the first column. Its tree of users starts with the crate itself.
    if re.search(r"\bERROR\b", output):
        return []
    named = []
    for block in re.split(r"(?m)^(?=[a-z]+(?:\[|:))", output):
        if not block.startswith("error"):
            continue
        title = re.match(r"error\[([\w-]+)\]: (.*)", block)
        crate = re.search(r"(?m)^\s*├ (\S+ v\d\S*)", block)
        if not title or not crate:
            return []
        named.append(f"{crate[1]}: {title[2]} ({title[1]})")
    return named


def patch_policy(root: Path) -> None:
    """Upstream audits are necessary, but do not attest the modified local bytes."""
    metadata = json.loads((root / "vendor/zk-sdk/UPSTREAM.json").read_text())
    # Do not let missing/duplicate provenance entries erase upstream obligations.
    packages = metadata["packages"]
    if len(packages) != len(SDK_PATCHES) or {
        p["name"]: p["version"] for p in packages
    } != SDK_PATCHES:
        raise ValueError("SDK patch provenance inventory differs from six pinned packages")
    policies = tomllib.loads((root / "supply-chain/config.toml").read_text()).get("policy", {})
    for package in packages:
        if policies.get(package["name"], {}).get("audit-as-crates-io") is not True:
            raise ValueError(f"vendored {package['name']} lacks explicit upstream audit policy; "
                             "path dependencies must not silently count as audited first-party source")
    # This requires an independent source review of the pinned patch delta too;
    # it is not a cryptographic attestation that such a review occurred.
    subprocess.run([sys.executable, "vendor/zk-sdk/verify.py"], cwd=root, check=True)


def sbom_paths(root: Path) -> list[Path]:
    paths = []
    for manifest in MANIFESTS:
        metadata = json.loads(subprocess.check_output([
            os.environ.get("CARGO", "cargo"), "metadata", "--manifest-path", str(manifest),
            "--locked", "--offline", "--no-deps", "--format-version", "1",
        ], cwd=root))
        members = set(metadata["workspace_members"])
        if not members:
            raise ValueError(f"empty workspace member inventory: {manifest}")
        found = set()
        for package in metadata["packages"]:
            if package["id"] not in members:
                continue
            found.add(package["id"])
            path = Path(package["manifest_path"]).parent / f"{package['name']}.cdx.json"
            relative = path.relative_to(root)
            content = json.loads(path.read_text())  # Missing/empty output fails closed.
            if content.get("bomFormat") != "CycloneDX" or content.get("metadata", {}).get("component", {}).get("name") != package["name"]:
                raise ValueError(f"wrong SBOM component identity: {relative}")
            paths.append(relative)
        if found != members:
            raise ValueError(f"incomplete workspace member metadata: {manifest}")
    return sorted(set(paths))


def run_graphs(action: str, root: Path = ROOT) -> int:
    """0: every graph passed. 1: one did not. `locks` answers 1 only when Cargo refused a lock
    that no longer fits, and 2 for any other failure, such as an index it could not reach.
    `fetch`, `vet` and `deny-integrity` answer 2 when a fault has no name."""
    failed = 0
    manifests = MANIFESTS
    if action in ("watch-advisories", "locks"):
        manifests += STANDALONE
    if action == "locks":
        manifests += (NATIVE_COMPOSITION,)
    for manifest in manifests:
        lock = root / manifest.with_name("Cargo.lock")
        try:
            (root / manifest).read_bytes()
            before = lock.read_bytes()
            print(f"Dependency graph: {manifest} ({action})", flush=True)
            env = os.environ.copy()
            if action == "sbom":
                # cyclonedx has no --locked switch. Fetch first, disable its network,
                # and reject any lockfile change rather than publishing a new graph.
                env["CARGO_NET_OFFLINE"] = "true"
            result = subprocess.run(command(action, manifest, root), cwd=root, env=env, check=False,
                                    stdout=subprocess.PIPE if action in NAMED else None,
                                    stderr=subprocess.PIPE if action == "locks" else
                                    subprocess.STDOUT if action in NAMED else None, text=True)
            if action in NAMED:
                print(result.stdout, end="", flush=True)
                if result.returncode:
                    found = faults(action, result.stdout)
                    for fault in found:
                        print(f"::error file={lock.relative_to(root)}::{fault}", flush=True)
                    if not found:
                        print(f"ERROR: {action} failed for {manifest}, its reason is above", flush=True)
                    failed = max(failed, 1 if found else 2)
            if action == "locks":
                print(result.stderr, end="", flush=True)
            if result.returncode != 0 and action not in NAMED:
                stale = True
                if action == "locks":
                    stale = bool(faults(action, result.stderr))
                    advice = ("This lock is out of date. Run "
                              f"`cargo metadata --format-version 1 --manifest-path {manifest} > /dev/null` "
                              "and commit it" if stale else "Cargo could not check this lock (its reason is above)")
                    print(f"::error file={lock.relative_to(root)}::{advice}", flush=True)
                failed = max(failed, 1 if stale else 2)
            if lock.read_bytes() != before:
                raise ValueError(f"dependency operation changed {lock.relative_to(root)}")
        except (OSError, ValueError) as error:
            print(f"ERROR: {error}", file=sys.stderr)
            if action in NAMED:
                # Without the folder, which is another one for the base.
                print(f"::error::{manifest}: {str(error).replace(str(root), '')}", flush=True)
            failed = 2 if action == "locks" else max(failed, 1)
    return failed


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=ACTIONS)
    args = parser.parse_args()
    try:
        if args.action == "patch-policy":
            patch_policy(ROOT)
            return 0
        if args.action == "sbom-paths":
            paths = sbom_paths(ROOT)
            sys.stdout.buffer.write(b"\0".join(os.fsencode(p) for p in paths) + b"\0")
            return 0
        return run_graphs(args.action)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
