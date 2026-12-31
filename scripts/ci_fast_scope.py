#!/usr/bin/env python3
"""What must the single required `ci-fast` job run for this change?

    ci_fast_scope.py                      # writes the step outputs ci-fast.yml consumes
    ci_fast_scope.py --base origin/main   # locally: the tier, why, and what to run
    ci_fast_scope.py --everything "<why>" # the whole set, with WHY as the reason

ONE place decides two things, in this order:

  1. RUST. Can the diff affect any Rust build or test at all? A path can only through a
     crate that reads it: its own crate directory under `crates/`, or an attribution in
     ci/path-ownership.toml — plus the handful of files at `_EVERYTHING_PATHS` that
     belong to no crate and redefine the build for all of them. Every other path has no
     reader, and scripts/ci_audit_inputs.py is what makes that true: it requires every
     out-of-crate input of a crate to be declared in that map, so an undeclared read is a
     finding there rather than a silent narrowing here. (`ci_select.py` keeps its wider
     trigger table unchanged — every other workflow reads it.)
  2. TIER. `full` for the audited `_FULL_TIER` crate list below and for every
     uncertainty; `quick` otherwise. Both test the directly changed crates. `full` adds
     their slow list, Clippy of every dependent, and the tests of the `WITNESSES` that
     depend on the change; a shared input or an uncertainty tests the whole set. The
     other dependents' tests run on main (ci-main.yml). A repeat of a green pull-request
     run keeps full Clippy but can run quick tests on the new merge.

EVERY UNCERTAINTY TAKES `everything()`: a constant set that needs no cargo metadata — a
set narrowed through a dependency graph we have just said we do not trust would be a check
that goes green having run nothing — UNION every workspace member the diff touches, so the
widest answer never runs less than a narrow one would. `outputs()` raises rather than return
a full tier with nothing at all to run.

THE PLAN IS MADE BY THE BASE COMMIT'S COPY of this file and of `ci_select.py`, against the
merged tree (ci-fast.yml): the rules that decide what a pull request must run are not the
pull request's own to rewrite (docs/branch-protection.md).
"""

from __future__ import annotations

import argparse
import fnmatch
import json
import os
import re
import subprocess
import sys
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ci_select  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]

# Every crate whose tests this required check runs today. `full` runs the affected
# subset of exactly this set, so the tier can never test LESS than today for a diff
# that reaches one of them. Kept in step with ci-main.yml by test_ci_fast_scope.py.
CORE_CRATES = [
    "sparq-core", "sparq-substrate", "sparq-engine", "sparq-cli", "sparq-server",
    "sparq-lws-core", "sparq-lws-authn", "sparq-lws-authn-saml",
    "sparq-lws-authn-openid", "sparq-lws-authn-ssi", "sparq-solid",
]
#: The shared nextest leg covers the core crates plus sparq-reason.
NEXTEST_TODAY = {*CORE_CRATES, "sparq-reason"}
#: These crates have their own commands outside the shared nextest and doctest legs.
PROOF_CRATES = {"sparq-zkrdf", "sparq-zk-exact"}
DEDICATED = {"sparq-merkle-suite", *PROOF_CRATES}
#: A full run tests these too when they depend on the changed crates. The access decisions
#: rest on limits and orders of the crates below them, and a wrong decision exposes data, so
#: it must not wait for main's run. Every other dependent is compiled by Clippy here and
#: tested on main.
WITNESSES = {"sparq-solid"}
#: EVERY crate this check can run anything for. The whole set, as a CONSTANT: every
#: fallback needs an affected set without asking cargo for the dependency graph — either
#: because the graph is what failed, or because the change is exactly the case where the
#: graph is not to be trusted. Pinned against the workflow and against the real workspace
#: by test_ci_fast_scope.py.
EVERYTHING = sorted({*NEXTEST_TODAY, *DEDICATED, "sparq-conformance"})
#: Members with no doctestable library: `cargo test -p <them> --doc` exits non-zero with
#: "no library targets found in package", so they are never on the `--doc` command line.
#: test_ci_fast_scope.py derives this from the crate tree, so it cannot drift.
NO_DOCTESTS = {
    "sparq-bench",
    "sparq-cli",
    "sparq-py",
}
#: The LWS server is linted and tested WITH its opt-in SAML suite: the released binary has
#: it, it only adds code, and one build then runs every test of the crate, a new SAML test
#: included. Every command line that names the crate takes the feature, or it would build
#: the crate again. ci-main.yml runs the whole suite both with and without it.
_TEST_FEATURES = {"sparq-lws-core": "sparq-lws-core/authn-saml"}
#: The guard suites this job runs itself, and what they read. Python only and no
#: cargo, so they can run on a tier that promises no toolchain — and they must, because
#: they are what stands between a mistake in the tables here and a check that narrows
#: itself. On the full tier they always run.
GUARD_SUITES = ("scripts.tests.test_ci_fast_scope", "scripts.tests.test_path_ownership",
                "scripts.tests.test_ci_exact_evaluator_paths",
                "scripts.tests.test_ci_new_failure")
_GUARD_INPUTS = ("scripts/", ".github/workflows/", ".github/actions/")
#: A crate joins the workspace by its directory alone. Its manifest runs the guards, so a
#: new sensitive crate that is missing from `_FULL_TIER` turns this check red.
_CRATE_MANIFEST = re.compile(r"crates/[^/]+/Cargo\.toml")
#: The branches of scripts/merge/batch.py.
BATCHES = "refs/heads/claude/merge-batch-"
#: Inputs to the unsafe site check. Checked from the
#: diff this selector already has, rather than from a second path filter reading a capped
#: file list out of the API.
_UNSAFE_INPUTS = ("crates/", "compliance/memsafety/unsafe-register.md",
                  "scripts/unsafe-gate.py", "scripts/lib/unsafe_register.py", "scripts/lib/ratchet.py",
                  ".github/workflows/ci-fast.yml", ".github/workflows/ci-main.yml")


@dataclass(frozen=True)
class _SharedPath:
    pattern: str
    reason: str
    proofs: bool


# No crate owns these inputs, so each selects the whole set. Only changes to how
# proofs are built or selected also need the dedicated suites before the merge.
_EVERYTHING_PATHS = [
    _SharedPath("rust-toolchain", "the compiler pin affects all codegen", proofs=True),
    _SharedPath("rust-toolchain.toml", "the compiler pin affects all codegen", proofs=True),
    _SharedPath(".cargo/**", "global rustflags, registries and build config", proofs=True),
    _SharedPath("vendor/**", "vendored code in the workspace dependency graph", proofs=True),
    _SharedPath(".github/workflows/ci-fast.yml", "the required check itself", proofs=True),
    _SharedPath("scripts/ci_fast_scope.py", "this selector", proofs=True),
    _SharedPath("scripts/check-exact-tests.py", "the exact proof test selection", proofs=True),
    _SharedPath("Cargo.toml", "the workspace manifest", proofs=False),
    _SharedPath("clippy.toml", "workspace lint settings", proofs=False),
    _SharedPath(".clippy.toml", "workspace lint settings", proofs=False),
    _SharedPath(".config/nextest.toml", "test profiles and the slow list", proofs=False),
    _SharedPath(".github/workflows/ci-main.yml", "the post-merge check", proofs=False),
    _SharedPath("scripts/ci_select.py", "the affected crate selector", proofs=False),
    _SharedPath("ci/path-ownership.toml", "the ownership map", proofs=False),
    _SharedPath("scripts/ci_audit_inputs.py", "the audit of out-of-crate reads", proofs=False),
    _SharedPath("scripts/workspace_members.py", "the member list the audit reads", proofs=False),
    _SharedPath("scripts/fetch-conformance.sh", "the W3C suite fetch", proofs=False),
    _SharedPath("scripts/lib/fetch-retry.sh", "the fetch retry helper", proofs=False),
    _SharedPath("scripts/ci-free-disk.sh", "disk space for the full build", proofs=False),
]

# ---------------------------------------------------------------------------
# THE AUDITED FULL-TIER CRATE LIST. Each entry says why the original run needs full.
#
# A `/**` suffix is a directory prefix (the directory itself or anything under it);
# a `*` elsewhere is an fnmatch wildcard; any other entry is an exact repo path.
#
# NO EXEMPTIONS. The three crates whose entries say so are listed WHOLE, with no
# per-module carve-out, because none could be justified: every one of their source files
# names at least one of access control, crypto, keys, sessions, stored bytes or the
# network (measured over all of them; test_ci_fast_scope.py re-runs that scan and reds if
# an exemption is added while it still finds nothing clean). An exemption needs that
# proof, not a reason in prose.
# ---------------------------------------------------------------------------
_FULL_TIER: list[tuple[str, str]] = [
    # -- the storage substrate every evaluator and server reads ---------------
    ("crates/sparq-core/**",
     "store byte layout, the RDF parsers and the mmap/dict-spill unsafe surface"),
    ("crates/sparq-substrate/**",
     "the shared zero-overhead eval substrate the engine and every reasoner link"),
    # -- authentication, authorisation, access control, policy ----------------
    # WHOLE CRATES, not a list of their auth modules: a module list can only be as right
    # as the last person to read all of them, and a NEW file defaults to quick. These
    # three are a networked storage server, its HTTP surface and the authorisation
    # decision layer over them (see NO EXEMPTIONS above).
    ("crates/sparq-solid/**", "the WAC/ACP/ODRL decision layer and the auth view"),
    ("crates/sparq-lws-core/**",
     "the Linked Web Storage server: authentication, access control, sessions and storage"),
    ("crates/sparq-server/**", "the HTTP surface: authorisation, CORS, redaction and audit"),
    # The rest of the LWS estate in one entry: authn (Solid-OIDC/DPoP, SAML, OpenID, SSI),
    # the blob planes and their key grammar, the e1 envelope's key providers, the wasm
    # surface and the room relay. Every one of them is auth, crypto, storage or network.
    ("crates/sparq-lws-*/**", "the Linked Web Storage estate: authn, blob storage, keys"),
    ("crates/sparq-attest/**", "the attestation verifiers that key release and TEE proofs rely on"),
    ("crates/sparq-e2ee-ng/**", "the opt-in end-to-end-encryption profile's primitives"),
    ("crates/sparq-e2ee-ng-broker/**", "the encrypted-block broker: its network protocol and store"),
    ("crates/sparq-e2ee-sync/**", "the encrypted sync client: keys, stored bytes and its broker link"),
    ("crates/sparq-crdt/**", "the replication journal and the decoder of peers' envelopes"),
    ("crates/sparq-policy/**", "the policy engine"),
    ("crates/sparq-policy-wasm/**", "the policy engine as a browser module"),
    ("crates/sparq-trust/**", "the trust graph that admits principals"),
    ("crates/sparq-wac-oracle/**", "the Web Access Control decision oracle"),
    ("crates/sparq-control-name/**",
     "the control-document name rule that decides which writes need Control"),
    ("crates/sparq-secprop-vocab/**",
     "the security-property IRIs every policy decision compares against"),
    # -- the ZK / proof estate and the formats its verifiers are bound to -----
    # The zkRDF entry comes FIRST: first match wins, and `sparq-zk*` would swallow it.
    ("crates/sparq-zkrdf/**", "the zkRDF verifier and the published-proof exchange"),
    ("crates/sparq-zk*/**", "the ZK prover/verifier estate"),
    ("crates/sparq-whir/**", "the hash-based proof system of the exact engine"),
    ("crates/sparq-merkle-suite/**", "the frozen SHA Merkle suite a published proof commits to"),
    ("crates/sparq-vc/**", "verifiable credentials"),
    ("crates/sparq-canon/**", "RDF canonicalisation — every commitment is taken over its output"),
    ("crates/sparq-query-protocol/**", "the query/proof wire protocol"),
    ("crates/sparq-mpc/**", "the multi-party computation protocols"),
    ("crates/sparq-mpc-wasm/**", "the multi-party computation protocols as a browser module"),
    # -- what decodes bytes nobody in this repo wrote --------------------------
    ("crates/sparq-fedclient-wasm/**", "the workbench parser for endpoint descriptors"),
    ("crates/sparq-prov-wasm/**", "the workbench reader of stored RDF for lineage"),
    ("crates/sparq-hdt/**", "a binary archive format decoded from untrusted bytes"),
    ("crates/sparq-codec/**", "compressed RDF files decoded from untrusted bytes"),
    ("crates/sparq-parse/**", "compressed result frames decoded from untrusted bytes"),
    ("crates/sparq-jsonld/**", "the JSON-LD document pipeline"),
    ("crates/sparq-shaclc/**", "the SHACL compact-syntax parser"),
    ("crates/sparq-n3-patch/**", "the parser and solver for patches clients send to both servers"),
    ("crates/sparq-terse/**", "the shorthand transpiler that emits SPARQL"),
    # -- what carries bytes to and from somewhere else -------------------------
    ("crates/sparq-http3/**", "the HTTP/3-over-QUIC transport bridge"),
    ("crates/sparq-fedclient/**", "outbound federated fetches to remote endpoints"),
    ("crates/sparq-engine-service/**", "the outbound SERVICE client and its egress limits"),
    ("crates/sparq-serve/**", "the serving core's snapshot ring"),
    ("crates/sparq-mcp/**", "an exposed protocol server"),
]

#: THE RULE FOR A NEW CRATE. A crate whose role touches access control, authentication,
#: cryptography or key handling, sessions, stored bytes, or the network — anything it
#: parses, serves, fetches or persists — belongs on the list above BEFORE it merges, as a
#: whole-crate entry with its reason. Everything else is quick by default: its own tests
#: and the clippy pass run, and the nightly workspace suites are the backstop.
#: test_ci_fast_scope.py asserts that every crate matching the LWS, ZK and policy families
#: is covered, so a new crate in one of those families cannot be forgotten.


def _matches(path: str, pattern: str) -> bool:
    """Match case exactly. A directory pattern includes the directory itself."""
    if pattern.endswith("/**"):
        root = pattern[:-3]
        return fnmatch.fnmatchcase(path, root) or fnmatch.fnmatchcase(path, root + "/*")
    return fnmatch.fnmatchcase(path, pattern)


def full_tier_match(path: str) -> str | None:
    """The reason `path` selects the full tier, or None."""
    return next((why for pattern, why in _FULL_TIER if _matches(path, pattern)), None)


def everything_match(path: str) -> _SharedPath | None:
    """The shared input that makes the whole set run, if any."""
    return next((rule for rule in _EVERYTHING_PATHS if _matches(path, rule.pattern)), None)


def _under(path: str, directory: str) -> bool:
    """Is `path` that directory itself, or something inside it?"""
    return path == directory or path.startswith(directory.rstrip("/") + "/")


def _git(root: Path, *args: str) -> str:
    return subprocess.run(["git", *args], cwd=root, check=True,
                          capture_output=True, text=True).stdout.strip()


def _members(root: Path) -> dict[str, str]:
    """`crates/<dir>` -> package name, read from the manifests of the tree being planned.

    The directory is what attributes a path to a crate; the name is what `-p` takes. A
    manifest this cannot read is left out, and `_changed_crates` then raises for any path
    in that directory: the check widens and cargo reports the manifest. Empty for a tree
    with no crates at all, and `everything()` then keeps its whole constant set rather
    than filtering it against nothing.
    """
    out: dict[str, str] = {}
    for manifest in sorted((root / "crates").glob("*/Cargo.toml")):
        try:
            with manifest.open("rb") as handle:
                name = tomllib.load(handle).get("package", {}).get("name")
        except (OSError, tomllib.TOMLDecodeError):
            continue
        if isinstance(name, str):
            out[f"crates/{manifest.parent.name}"] = name
    return out


def _lock_records(text: str) -> tuple[dict[tuple, tuple], dict[str, frozenset]]:
    """What a Cargo.lock resolves: (external packages, the packages with no source).

    An external package maps to its checksum and its dependency edges. One of this repo
    maps to its edges alone: its version comes from a manifest, which is in the diff. An edge is
    written as short as the lock allows (`foo`, `foo 1.2.3` once there are two versions,
    then the source as well), so each is resolved to the package it names before it is
    compared; otherwise a second version of `foo` would look like a change to every
    package that uses the first. An edge to a package of this repo is its name alone.
    """
    packages = tomllib.loads(text).get("package", [])
    by_name: dict[str, list[dict]] = {}
    for package in packages:
        by_name.setdefault(package["name"], []).append(package)

    def edge(entry: str) -> tuple:
        name, version, source = (entry.split(" ", 2) + [None, None])[:3]
        source = source.strip("()") if source else None
        found = [p for p in by_name.get(name, [])
                 if version in (None, p["version"])
                 and (source is None or p.get("source", "").split("#")[0] == source.split("#")[0])]
        if len(found) != 1:
            raise ci_select.SelectorError(f"Cargo.lock: {entry!r} names {len(found)} packages")
        target = found[0]
        return (name, target["version"], target["source"]) if target.get("source") else (name,)

    externals, local = {}, {}
    for p in packages:
        edges = frozenset(edge(entry) for entry in p.get("dependencies", []))
        if p.get("source"):
            externals[p["name"], p["version"], p["source"]] = (p.get("checksum"), edges)
        else:
            local[p["name"]] = edges
    return externals, local


def _lock_changes(root: Path, base: str) -> tuple[set[str], bool]:
    """(the crates of this repo whose resolved dependencies this change moves, whether
    every EXTERNAL package the base resolved is still there and the same in everything).

    When the second is false the difference is attributable to no crate and takes the
    whole set. Otherwise the diff only ADDS external packages, and what it can change is
    reachable through the crates whose files or dependencies it edits. A lock that cannot
    be read raises, which is itself an uncertainty.
    """
    before, ours_before = _lock_records(_git(root, "show", f"{base}:Cargo.lock"))
    after, ours = _lock_records((root / "Cargo.lock").read_text(encoding="utf-8"))
    moved = {name for name in ours_before.keys() | ours.keys()
             if ours_before.get(name) != ours.get(name)}
    return moved, all(after.get(key) == record for key, record in before.items())


# ---------------------------------------------------------------------------
# The slow list lives in .config/nextest.toml (one place, a reason per entry);
# `profile.quick`'s default-filter leaves those tests out and the `ci` profile keeps
# running them. scripts/check-nextest-slow-list.py proves the three stay in step.
# ---------------------------------------------------------------------------
_SLOW_ENTRY = re.compile(
    r'^\s*\{\s*filter\s*=\s*"(?P<filter>[^"]+)"\s*,'
    r'\s*reason\s*=\s*"(?P<reason>[^"]*)"\s*,'
    r'\s*main_step\s*=\s*"(?P<main_step>[^"]*)"\s*\}\s*,?\s*$')


def slow_tests(root: Path = ROOT) -> list[dict[str, str]]:
    """The `[sparq.slow-tests] entries` of .config/nextest.toml, in order.

    Parsed with a regex rather than tomllib so the entries keep their order and their
    one-line-per-entry shape, which check-nextest-slow-list.py reads the same way.
    """
    text = (root / ".config/nextest.toml").read_text(encoding="utf-8")
    block = re.search(r"(?ms)^\[sparq\.slow-tests\]\s*$.*?^entries\s*=\s*\[(.*?)^\]\s*$", text)
    if not block:
        raise ci_select.SelectorError("no [sparq.slow-tests] entries in .config/nextest.toml")
    out = []
    for line in block[1].splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        match = _SLOW_ENTRY.match(line)
        if not match:
            raise ci_select.SelectorError(f"malformed [sparq.slow-tests] entry: {line.strip()}")
        out.append(match.groupdict())
    if not out:
        raise ci_select.SelectorError("[sparq.slow-tests] entries is empty")
    return out


def slow_filterset(root: Path = ROOT) -> str:
    """The slow list as one nextest filterset: `package(=p) & binary(=a) + ...`."""
    return " + ".join(entry["filter"] for entry in slow_tests(root))


@dataclass
class Plan:
    tier: str  # "none" | "quick" | "full"
    rust: bool
    reason: str
    changed: list[str] = field(default_factory=list)   # directly changed members
    affected: list[str] = field(default_factory=list)  # their reverse closure
    #: None keeps every path-based gate on for the whole set.
    paths: list[str] | None = None
    all_proofs: bool = False  # Also test proof crates that did not change.
    #: The first success of this run, or 0 for a batch of the merge queue, whose pull requests
    #: each passed alone.
    repeat_of: int | None = None
    #: A shared input or an uncertainty: which crates depend on the change is not known, so
    #: every crate of the set is tested.
    whole: bool = False

    @property
    def scope(self) -> list[str]:
        """The crates this plan may test: the diff, and in `full` also its witnesses."""
        if self.whole:
            return self.affected
        if self.tier == "full":
            return sorted({*self.changed, *(WITNESSES & set(self.affected))})
        return self.changed

    def touches(self, prefixes: tuple[str, ...]) -> bool:
        """Does the diff reach one of `prefixes`? An unknown diff reaches everything."""
        if self.paths is None:
            return True
        return any(_under(p, x) if x.endswith("/") else p == x
                   for p in self.paths for x in prefixes)


def _whole_set(reason: str, names: set[str], touched: set[str], *, proofs: bool) -> Plan:
    """Keep the same build and ordinary tests regardless of the proof decision."""

    def keep(crates: set[str] | list[str]) -> list[str]:
        return sorted((set(crates) & names if names else set(crates)) | touched)

    affected = keep(EVERYTHING)
    if not proofs:
        deferred = sorted(PROOF_CRATES.intersection(affected) - touched)
        if deferred:
            reason += f" (proof suites left to main for {', '.join(deferred)})"
    return Plan("full", True, reason, keep(NEXTEST_TODAY), affected, all_proofs=proofs,
                whole=True)


def everything(reason: str, paths: list[str] | None = None, root: Path = ROOT,
               base: str = "HEAD^1") -> Plan:
    """The whole set: every crate this check can run anything for, PLUS every workspace
    member `paths` changes, attributed exactly as a narrow plan attributes them, so the
    widest answer never runs less than a narrow one would.

    Best effort where a narrow plan would raise: this only ever ADDS crates, so what
    cannot be read adds none. The plan itself carries no diff, and every step keyed on one
    runs.

    Derived from NO cargo metadata: a fallback is exactly the case where the dependency
    graph is what cannot be trusted. A listed crate with no manifest in the tree being
    planned is dropped — naming it with `-p` would exit 101 and say nothing about this
    change.
    """
    members = _members(root)
    names = set(members.values())
    try:
        ownership = ci_select.load_ownership_map(str(root / "ci/path-ownership.toml"))
    except Exception:
        ownership = []
    touched = set().union(*(_attributed(path, members, ownership) for path in paths or []))
    if "Cargo.lock" in (paths or []):
        try:
            touched |= _lock_changes(root, base)[0]
        except Exception:
            pass
    return _whole_set(reason, names, touched & names, proofs=True)


def _diff(root: Path, base: str | None = None) -> tuple[str, list[str]]:
    """(the commit this change is measured against, the paths it brings to it).

    On a pull request GitHub checks out a two-parent TEST MERGE and `GITHUB_SHA` is that
    merge, so the base is its first parent; anything else is not the checkout this
    selector was written for and is an uncertainty. `--base <ref>` is the local mode and
    uses that ref's merge base instead.
    """
    if base is not None:
        merge_base = _git(root, "merge-base", base, "HEAD")
        return merge_base, ci_select.git_changed_paths(merge_base, "HEAD", str(root))
    line = _git(root, "rev-list", "--parents", "-n", "1", "HEAD").split()
    if len(line) != 3 or line[0] != os.environ.get("GITHUB_SHA"):
        raise ci_select.SelectorError("HEAD is not this run's two-parent test merge")
    return line[1], ci_select.git_changed_paths(line[1], "HEAD", str(root))


def _touched(root: Path) -> list[str] | None:
    """What HEAD brings to its first parent, or None: the best effort for `everything()`.

    Right for the test merge of a pull request and for a merge queue's commit alike. It is
    never what a NARROW answer rests on; that is `_diff`, which checks the checkout first.
    """
    try:
        return ci_select.git_changed_paths("HEAD^1", "HEAD", str(root))
    except Exception:
        return None


def _attributed(path: str, members: dict[str, str], ownership: list[dict]) -> set[str]:
    """The crates one path counts for, by name, whether or not each is a member.

    THE OWNERSHIP MAP IS READ FIRST, wherever the path sits: what it attributes to crates
    counts for those crates even outside `crates/`, and its `readers` entries only ever
    add. The crate DIRECTORY the path sits in counts too, and is dropped only for a
    `safe = true` path — the map's own proof that nothing reads it.
    """
    out = set(ci_select.additional_readers(path, ownership))
    verdict = ci_select.apply_ownership_map(path, ownership)
    if verdict is None or verdict[0] != "safe":
        out.update(verdict[1] if verdict else [])
        out.update(name for directory, name in members.items() if _under(path, directory))
    return out


def _changed_crates(paths: list[str], members: dict[str, str],
                    ownership: list[dict]) -> set[str]:
    """The workspace members this diff changes.

    A name the map gives that is no member of the tree raises, because an attribution this
    cannot honour has to widen the check rather than shrink it. So does a path under
    `crates/` that nothing accounts for: its crate's manifest is missing or unreadable, and
    "no crate reads it" is then the one thing this cannot say.
    """
    names = set(members.values())
    out: set[str] = set()
    for path in paths:
        crates = _attributed(path, members, ownership)
        if strangers := sorted(crates - names):
            raise ci_select.SelectorError(
                f"ci/path-ownership.toml gives {path} to {strangers[0]}, which is no member")
        if (not crates and _under(path, "crates")
                and ci_select.apply_ownership_map(path, ownership) is None):
            raise ci_select.SelectorError(
                f"{path} is in no crate this tree has a readable manifest for")
        out |= crates
    return out


def _read_attempt(repo: str, run: int, number: int) -> bytes:
    path = f"repos/{repo}/actions/runs/{run}/attempts/{number}"
    return subprocess.check_output(["gh", "api", "-X", "GET", path], stderr=subprocess.PIPE)


def _first_success(root: Path) -> int | None:
    """Only the first success is sure to have run without this shortcut."""
    try:
        current = os.environ.get("GITHUB_RUN_ATTEMPT", "1")
        if current == "1" or not os.environ.get("GH_TOKEN"):
            return None
        run_id = os.environ["GITHUB_RUN_ID"]
        repo = os.environ["GITHUB_REPOSITORY"]
        if not repo or not all(re.fullmatch("[1-9][0-9]*", s) for s in (current, run_id)):
            return None
        run = int(run_id)
        # The API names the PR head. GITHUB_SHA names our new merge.
        head = _git(root, "rev-parse", "--verify", "HEAD^2")
        for number in range(1, int(current)):
            row = json.loads(_read_attempt(repo, run, number))
            if (type(row["id"]) is not int or row["id"] != run
                    or type(row["run_attempt"]) is not int or row["run_attempt"] != number
                    or row["repository"]["full_name"] != repo
                    or row["event"] != "pull_request" or row["head_sha"] != head
                    or row["path"].split("@", 1)[0] != ".github/workflows/ci-fast.yml"
                    or row["status"] != "completed"
                    or not isinstance(row["conclusion"], str) or not row["conclusion"]):
                return None
            # A failed or cancelled repeat cannot undo this success. The run fixes
            # the head and every attempt tests a fresh merge with main.
            if row["conclusion"] == "success":
                return number
    except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError, AttributeError):
        return None
    return None


def _is_batch() -> bool:
    """Did the merge queue push several green pull requests to test them together?

    scripts/merge/batch.py makes the pushed commit a merge into the main of then, as GitHub's
    test merge is. A push to this branch by anybody else only gets the shorter tests too: a
    result there counts for no pull request, unless the queue finds that pull request in it and
    a green run of its own.
    """
    return (os.environ.get("GITHUB_EVENT_NAME") == "push"
            and os.environ.get("GITHUB_REF", "").startswith(BATCHES))


def plan(root: Path = ROOT, base: str | None = None) -> Plan:
    """The tier for this change. Every uncertainty answers `everything()`."""
    event = os.environ.get("GITHUB_EVENT_NAME", "")
    batch = base is None and _is_batch()
    if base is None and event != "pull_request" and not batch:
        # merge_group is the queue's own ref, whose diff is not this selector's shape:
        # the whole set runs there, every time. Any other event is not a shape it knows at
        # all, which is itself an uncertainty.
        return everything(f"{event or 'unknown'} event: the whole set runs",
                          _touched(root), root)
    if base is None and not batch and os.environ.get("GITHUB_BASE_REF") != "main":
        return everything("not a pull request into main: its result would stay on the "
                          "commit after a retarget", _touched(root), root)
    paths: list[str] | None = None
    base_rev = "HEAD^1"
    try:
        base_rev, paths = _diff(root, base)
        if not paths:
            return everything("empty diff", paths, root)
        ownership = ci_select.load_ownership_map(str(root / "ci/path-ownership.toml"))
        members = _members(root)
        if not members:
            raise ci_select.SelectorError("no readable workspace members under crates/")
        changed = _changed_crates(paths, members, ownership)
        if "Cargo.lock" in paths:
            moved, same_externals = _lock_changes(root, base_rev)
            if not same_externals:
                return everything("Cargo.lock: an external package the base resolved is "
                                  "gone or differs", paths, root, base_rev)
            changed |= moved
        # Resolve crate and lock changes first. A shared path must never hide a
        # removed crate or an unreadable input. Any match that needs proofs wins.
        shared = [(path, rule) for path in paths if (rule := everything_match(path))]
        if shared:
            names = set(members.values())
            if not changed <= names:
                raise ci_select.SelectorError(f"not workspace members: {sorted(changed - names)}")
            path, rule = next(((p, r) for p, r in shared if r.proofs), shared[0])
            full = _whole_set(f"{path}: {rule.reason}", names, changed, proofs=rule.proofs)
        elif not changed:
            # No crate reads any of it, so no Rust build or test here can see it: no
            # toolchain, no cache, no cargo. Not even `cargo metadata`, which under a
            # pinned rust-toolchain.toml is all three — so this decision is reached
            # BEFORE the dependency graph is ever asked for.
            return Plan("none", False, "no Rust effect: no crate reads the changed paths",
                        paths=paths)
        else:
            workspace = ci_select.parse_workspace(ci_select.load_metadata(None, str(root)))
            if not changed <= workspace.members:
                raise ci_select.SelectorError(
                    f"not workspace members: {sorted(changed - workspace.members)}")
            affected = sorted(set().union(*(ci_select.reverse_closure(crate, workspace.reverse_adj)
                                            for crate in changed)) & workspace.members)
            # Ownership and lock changes can reach a listed crate outside its directory.
            homes = [directory for directory, name in members.items() if name in changed]
            forced = next(((p, why) for p in [*paths, *homes] if (why := full_tier_match(p))), None)
            if not forced:
                return Plan("quick", True, f"quick tier: {' '.join(sorted(changed))} changed",
                            sorted(changed), affected, paths)
            full = Plan("full", True, f"{forced[0]} is on the full-tier list ({forced[1]})",
                        sorted(changed), affected, paths)

        # Only known full plans reach here. Shared inputs expand the build, so
        # use the original diff for quick tests.
        if batch:
            return Plan("quick", True, "each pull request of this batch passed its full plan alone. "
                        "Running quick tests with full Clippy on all of them together.",
                        sorted(changed), full.affected, full.paths, repeat_of=0)
        if base is None and (number := _first_success(root)):
            reason = (f"ci-fast repeat after attempt {number} passed the full plan for this head. "
                      "Running quick tests with full Clippy on current main.")
            return Plan("quick", True, reason, sorted(changed), full.affected, full.paths,
                        repeat_of=number)
        return full
    except Exception as exc:  # fail closed: an error never narrows the check
        return everything(f"selection failed: {exc}", paths or _touched(root), root, base_rev)


def _packages(crates: list[str]) -> str:
    return " ".join(f"-p {crate}" for crate in crates)


def _filterset(crates: list[str]) -> str:
    return " + ".join(f"package(={crate})" for crate in crates)


def _features(crates: list[str]) -> str:
    """The `--features` a command line naming `crates` needs, or nothing."""
    features = ",".join(_TEST_FEATURES[c] for c in crates if c in _TEST_FEATURES)
    return f"--features {features}" if features else ""


def outputs(p: Plan, root: Path = ROOT) -> dict[str, str]:
    """Every step output ci-fast.yml's single `ci-fast` job reads.

    Raises when a full tier has nothing to run at all. A full tier is what this check
    answers with whenever it cannot prove a narrower set is enough, so one that runs no
    clippy, no tests and none of the dedicated legs is not a conservative answer — it is a
    green check over an empty command line, which is the one failure mode this selector
    may not have.
    """
    scope = set(p.scope)
    # clippy: the affected crates among today's set, plus every directly changed member.
    # EXCLUDED, and left to ci.yml's nightly `clippy --workspace`: a changed path that is
    # no workspace member at all (vendor/**, fuzz/, gui/src-tauri/, zk/** — none can be
    # named with `-p` here) and every non-host feature leg (the wasm32-target clippy
    # runs). Every workspace member does build on a plain Linux runner with its default
    # features — that is what ci.yml's `clippy --workspace --all-targets` is.
    # Recheck the same targets and features against the new main, including test code.
    full_build = p.tier == "full" or p.repeat_of is not None
    linted = NEXTEST_TODAY | PROOF_CRATES if full_build else NEXTEST_TODAY
    clippy = sorted((set(p.affected) & linted) | set(p.changed)) if p.rust else []
    # nextest: the changed crates, and on `full` the rest of the scope within today's set.
    # The crates with a command line of their own are left off both.
    tested = (set(p.changed) - DEDICATED) | (scope & NEXTEST_TODAY)
    packages = sorted(tested)
    if p.tier == "full" and packages:
        # `--profile ci` runs the slow list; those binaries fork real processes and have
        # a step of their own that never retries, so they come off this leg by name.
        expression = f"({_filterset(packages)}) and not ({slow_filterset(root)})"
    else:
        expression = _filterset(packages)  # profile.quick's default-filter drops the list
    merkle = "sparq-merkle-suite" in scope
    # Each suite builds its own features. Dependency changes reach it on main.
    proofs = p.affected if p.all_proofs else p.changed
    if p.repeat_of is not None:
        proofs = []
    zkrdf = "sparq-zkrdf" in proofs
    zk_exact = "sparq-zk-exact" in proofs
    # The W3C ratchet keys on the REVERSE CLOSURE in both tiers, exactly as this check
    # does today, so an engine change still runs it in the quick tier.
    conformance = "sparq-conformance" in set(p.affected)
    if full_build and not (clippy or packages or merkle or zkrdf or zk_exact or conformance):
        raise ci_select.SelectorError(
            f"full tier with nothing to run (changed={p.changed}, affected={p.affected}): "
            f"a full tier means a narrow set could not be proven enough, so an empty "
            f"command line here would be a green check that ran nothing. Reason: {p.reason}")
    return {
        "tier": p.tier,
        "batch": str(_is_batch()).lower(),
        "rust": str(p.rust).lower(),
        "profile": "ci" if p.tier == "full" else "quick",
        "clippy": _packages(clippy),
        "clippy_any": str(bool(clippy)).lower(),
        "clippy_features": _features(clippy),
        "packages": _packages(packages),
        # `cargo test --doc` needs a library to have doctests in: naming a member without
        # one exits non-zero with "no library targets found in package".
        "doc_packages": _packages([c for c in packages if c not in NO_DOCTESTS]),
        "filterset": expression,
        "tests_any": str(bool(packages)).lower(),
        "features": _features(packages),
        # The slow list as a filterset, for the step that runs it.
        "slow": slow_filterset(root),
        # Legs with their own command line, each keyed on one crate as today.
        # Clippy above has the LWS server's SAML suite built in; this one lints it without.
        "lws_default": str("sparq-lws-core" in (p.affected if full_build else p.changed)).lower(),
        "durable": str(p.tier == "full" and "sparq-lws-core" in scope).lower(),
        "merkle": str(merkle).lower(),
        "zkrdf": str(zkrdf).lower(),
        "zk_exact": str(zk_exact).lower(),
        "conformance": str(conformance).lower(),
        # The unsafe register's own inputs, from this diff rather than a second filter.
        "unsafe_register": str(p.touches(_UNSAFE_INPUTS)).lower(),
        "guards": str(full_build or p.touches(_GUARD_INPUTS)
                      or any(map(_CRATE_MANIFEST.fullmatch, p.paths))).lower(),
        # The input audit shells out to `cargo metadata`, which with a pinned
        # rust-toolchain.toml is itself a toolchain install — exactly what a diff with no
        # Rust effect may not pay for. It keys on `rust` alone, which costs nothing: the
        # audit reads crate sources and the ownership map, and a change to either has
        # rust=true. (`ci-main.yml`'s `lint` job runs it after merges regardless.)
        "audit": str(p.rust).lower(),
    }


#: What to run locally for a tier, printed by `--base`. One line per step the job runs.
def _local_commands(values: dict[str, str]) -> list[str]:
    out = ["python3 scripts/verify-paper-evidence.py --strict",
           "python3 scripts/coverage-gate.py --check-tracked",
           "python3 scripts/coverage-presence.py --check",
           "python3 scripts/check-inference-report-drift.py",
           "python3 scripts/check-feature-test-execution.py --check",
           "python3 scripts/ci_audit_inputs.py --map-only",
           "python3 scripts/publish-strip.py --check-tree",
           "python3 scripts/rust-dependency-graphs.py locks  # if a Cargo.toml or Cargo.lock changed"]
    if values["clippy_any"] == "true":
        out.append(f"cargo clippy {values['clippy']} {values['clippy_features']} "
                   "--all-targets -- -D warnings")
    if values["lws_default"] == "true":
        out.append(f"cargo clippy {values['clippy']} --lib --bins --test storage_boot -- -D warnings")
    tests = f"cargo nextest run {values['packages']} {values['features']} --tests --no-fail-fast"
    if values["tests_any"] == "true":
        out.append(f"{tests} --profile {values['profile']} -E \"{values['filterset']}\"")
    if values["zk_exact"] == "true":
        out.append("filterset=$(python3 scripts/check-exact-tests.py pr-filter) && "
                   'cargo nextest run --locked -p sparq-zk-exact --profile ci --retries 0 --no-fail-fast -E "$filterset"')
    if values["durable"] == "true":
        out.append(f"{tests} --profile ci --retries 0 -E \"{values['slow']}\"")
    if values["doc_packages"]:
        out.append(f"cargo test {values['doc_packages']} {values['features']} --doc")
    if values["merkle"] == "true":
        out.append("cargo test -p sparq-merkle-suite --locked --test sha_parity")
    if values["zkrdf"] == "true":
        out.append("cargo test --locked -p sparq-zkrdf")
    if values["conformance"] == "true":
        out.append("./scripts/fetch-conformance.sh && cargo run --profile release-fast "
                   "-p sparq-conformance --bin sparq-conformance")
    if values["audit"] == "true":
        out.append("python3 scripts/ci_audit_inputs.py")
    if values["guards"] == "true":
        out.append(f"python3 -m unittest {' '.join(GUARD_SUITES)}")
        out.append("python3 scripts/check-nextest-slow-list.py")
    return out


def _parse_args(argv: list[str] | None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", metavar="REF",
                        help="plan the diff against REF's merge base and print what to run "
                             "locally, instead of writing the job's step outputs")
    parser.add_argument("--everything", metavar="WHY",
                        help="skip planning and emit the whole set, with WHY as the reason")
    parser.add_argument("--repo-root", metavar="DIR", default=None,
                        help="the working tree to plan (default: this file's own repo), so "
                             "ci-fast.yml can run the base commit's copy against the merge")
    parser.add_argument("--tables-root", metavar="DIR", default=None,
                        help="read the slow list from DIR instead of --repo-root, for a "
                             "rerun after the merged tree's own copy could not be used")
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = _parse_args(argv)
    root = Path(args.repo_root).resolve() if args.repo_root else ROOT
    tables = Path(args.tables_root).resolve() if args.tables_root else root
    if args.everything:
        p = everything(args.everything, _touched(root), root)
    else:
        p = plan(root, args.base)
    values = outputs(p, tables)
    # A reason can hold a file name, and a file name can hold anything.
    print(p.reason.encode("unicode_escape").decode("ascii"))
    print(f"tier={p.tier} rust={p.rust}")
    print(f"directly changed: {' '.join(p.changed) or 'none'}")
    print(f"affected: {' '.join(p.affected) or 'none'}")
    if args.base:
        print("\nrun locally:")
        print("\n".join(f"  {line}" for line in _local_commands(values)))
        return 0
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as fh:
        fh.writelines(f"{key}={value}\n" for key, value in values.items())
    if p.repeat_of is not None and (summary := os.environ.get("GITHUB_STEP_SUMMARY")):
        with open(summary, "a", encoding="utf-8") as fh:
            print(p.reason, file=fh)
    return 0


if __name__ == "__main__":
    sys.exit(main())
