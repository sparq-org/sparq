#!/usr/bin/env python3
"""What must the single required `ci-fast` job run for this change?

    ci_fast_scope.py                 # writes the step outputs ci-fast.yml consumes
    ci_fast_scope.py --base origin/main   # locally: the tier, why, and what to run
    ci_fast_scope.py --everything "<why>" # the metadata-free whole set

ONE place decides two things, in this order:

  1. RUST. Can the diff affect any Rust build or test at all? Decided from PATHS and the
     CLOSURE layer alone (no crate is changed and none is affected), so a prose,
     orchestration, deploy-only or CI-only diff pays no toolchain, no cache and no cargo.
     CI-only means a `.github/**`, `scripts/**`, `deny.toml` or `supply-chain/**` path
     proven to be read neither by this job nor by any crate — see `_CI_ONLY_ROOTS`, this
     file's own narrower view of a trigger table `ci_select` keeps wide for everyone else.
  2. TIER. `full` for the audited `_FULL_TIER` path list below and for every uncertainty;
     `quick` otherwise. `quick` tests the DIRECTLY CHANGED crates; `full` tests everything
     affected that this check tests today.

EVERY UNCERTAINTY TAKES `EVERYTHING`, a constant set that needs no cargo metadata: a
narrowed set derived from a graph we have just said we do not trust would be a check that
goes green having run nothing. `outputs()` raises rather than return a full tier with
nothing to lint or test. The uncertainties are: the merge queue (which must see the whole
set on the queue ref), a pull request into any branch but main, an empty diff, a changed
crate manifest or vendored crate (features unify over the whole build, so either can
change code the dependency graph calls unaffected), a `scripts/*.py` that shadows a
standard-library module, a checkout that is not GitHub's two-parent test merge, and any
error at all.

THE COPY THAT RUNS. ci-fast.yml runs this file FROM THE MERGE'S FIRST PARENT, with
`python3 -I`, so neither this selector's own rules nor its import path are the pull
request's to rewrite: a diff that drops its own crate from `_FULL_TIER`, or adds a
`scripts/<stdlib name>.py`, is planned by the base copy against the merged tree. If that
copy cannot be extracted, the whole set runs. Rewriting ci-fast.yml itself is outside what
this can reach: only review or a ruleset-level required workflow covers that.
"""

from __future__ import annotations

import argparse
import fnmatch
import os
import re
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ci_exact_evaluator_paths  # noqa: E402
import ci_select  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]

# Every crate whose tests this required check runs today. `full` runs the affected
# subset of exactly this set, so the tier can never test LESS than today for a diff
# that reaches one of them. Kept in step with ci-fast.yml by test_ci_fast_scope.py.
CORE_CRATES = [
    "sparq-core", "sparq-substrate", "sparq-engine", "sparq-cli", "sparq-server",
    "sparq-lws-core", "sparq-lws-authn", "sparq-lws-authn-saml",
    "sparq-lws-authn-openid", "sparq-lws-authn-ssi", "sparq-solid",
]
#: Everything this check runs under nextest today: the core crates plus sparq-reason.
NEXTEST_TODAY = {*CORE_CRATES, "sparq-reason"}
#: Crates this check tests through a command line of their OWN, never under nextest.
DEDICATED = {"sparq-merkle-suite", "sparq-zkrdf"}
#: EVERY crate this check can run anything for. The whole set, as a CONSTANT: every
#: fallback below needs an affected set without asking cargo for the dependency graph —
#: either because the graph is what failed, or because a manifest change is exactly the
#: case where the graph is not to be trusted. Pinned against the workflow and against the
#: real workspace by test_ci_fast_scope.py.
EVERYTHING = sorted({*NEXTEST_TODAY, *DEDICATED, "sparq-conformance"})
#: Members with no doctestable library: `cargo test -p <them> --doc` exits non-zero with
#: "no library targets found in package", so they are never on the `--doc` command line.
#: test_ci_fast_scope.py derives this from real cargo metadata, so it cannot drift.
NO_DOCTESTS = {"sparq-bench", "sparq-cli", "sparq-py"}
#: The guard suites this job runs itself (m3): their own files, plus the one checker that
#: is not already a full-tier path. Everything else they read is on `_FULL_TIER`, so a
#: change to it is a full tier and runs them anyway.
_GUARD_INPUTS = ("scripts/tests/", "scripts/check-nextest-slow-list.py",
                 ".github/workflows/ci-main.yml")
#: What the unsafe register and its count ratchet are derived from. Checked from the
#: diff this selector already has, rather than from a second path filter reading a capped
#: file list out of the API.
_UNSAFE_INPUTS = ("crates/", "compliance/memsafety/unsafe-register.md",
                  "bench/unsafe-snapshot.json", "scripts/unsafe-gate.py",
                  ".github/workflows/ci-fast.yml", ".github/workflows/ci-main.yml")
#: The guard suites this job runs (m3). Their own inputs are `_GUARD_INPUTS` plus the
#: full-tier paths, so a change to any of them runs them.
GUARD_SUITES = ("scripts.tests.test_ci_fast_scope", "scripts.tests.test_path_ownership")

# ---------------------------------------------------------------------------
# THE AUDITED FULL-TIER PATH LIST. One entry per surface, with the reason it may
# never run the narrow tier. A path matching ANY entry forces tier=full.
#
# A `/**` suffix is a directory prefix (the directory itself or anything under it);
# a `*` elsewhere is an fnmatch wildcard; any other entry is an exact repo path.
#
# ALSO-COVERED-ELSEWHERE: `vendor/`, `.cargo/`, `ci/path-ownership.toml`, `Cargo.toml`,
# `Cargo.lock` and `rust-toolchain*` are already `ci_select._FULL_TRIGGERS`, so the
# selector returns mode=full for them and `plan()` maps that to tier=full on its own.
# They are STILL named here: this list is the statement of record for what the required
# check will not narrow, and it must not depend on another file's trigger table staying
# as wide as it is today. The `.github/**` and `scripts/**` entries below are the
# opposite case — the trigger table is WIDER than this check needs, and these entries
# are the whole of what this check keeps from those roots (see _CI_ONLY_ROOTS).
# ---------------------------------------------------------------------------
#
# NO EXEMPTIONS. The three crates below are listed WHOLE, with no carve-out, because none
# could be justified: every one of their source files names at least one of access
# control, crypto, keys, sessions, stored bytes or the network (measured over all of
# them; test_ci_fast_scope.py re-runs that scan and reds if an exemption is added while
# it still finds nothing clean). An exemption needs that proof, not a reason in prose.
_FULL_TIER: list[tuple[str, str]] = [
    # -- the storage substrate every evaluator and server reads ---------------
    ("crates/sparq-core/**",
     "store byte layout, the RDF parsers and the mmap/dict-spill unsafe surface"),
    ("crates/sparq-substrate/**",
     "the shared zero-overhead eval substrate the engine and every reasoner link"),
    # -- authentication, authorisation, access control, policy ----------------
    # WHOLE CRATES, not a list of their auth modules. The per-module list this replaced
    # left these on the QUICK tier (each checked against that list): the ACP/WAC rule files
    # `sparq-solid/rules/*.n3`, the auth view's materializer `sparq-solid/src/materialize.rs`,
    # the session-query rewriter `sparq-solid/src/rewrite.rs`, the DPoP replay store
    # `sparq-lws-core/src/redis_replay.rs`, `sparq-server/src/http.rs` and the
    # `#[cfg(feature = "authn-saml")]` blocks in `sparq-lws-core/src/lws/mod.rs`. A module
    # list can only be as right as the last person to read all of them, and a NEW file
    # defaulted to quick. These three crates are a networked storage server, its HTTP
    # surface and the authorisation decision layer over them; too much of each is access
    # control, sessions, storage or network for the narrow tier to be trustworthy.
    ("crates/sparq-solid/**", "the WAC/ACP/ODRL decision layer and the auth view"),
    ("crates/sparq-lws-core/**",
     "the Linked Web Storage server: authentication, access control, sessions and storage"),
    ("crates/sparq-server/**", "the HTTP surface: authorisation, CORS, redaction and audit"),
    # The rest of the LWS estate in one entry: authn (Solid-OIDC/DPoP, SAML, OpenID, SSI),
    # the blob planes and their key grammar, the e1 envelope's key providers, the wasm
    # surface and the room relay. Every one of them is auth, crypto, storage or network.
    ("crates/sparq-lws-*/**", "the Linked Web Storage estate: authn, blob storage, keys"),
    ("crates/sparq-e2ee-ng/**", "the opt-in end-to-end-encryption profile's primitives"),
    ("crates/sparq-policy/**", "the policy engine"),
    ("crates/sparq-trust/**", "the trust graph that admits principals"),
    ("crates/sparq-wac-oracle/**", "the Web Access Control decision oracle"),
    ("crates/sparq-secprop-vocab/**",
     "the security-property IRIs every policy decision compares against"),
    # -- the ZK / proof estate and the formats its verifiers are bound to -----
    # The zkRDF entry comes FIRST: first match wins, and `sparq-zk*` would swallow it.
    ("crates/sparq-zkrdf/**", "the zkRDF verifier and the published-proof exchange"),
    ("crates/sparq-zk*/**", "the ZK prover/verifier estate"),
    ("crates/sparq-merkle-suite/**", "the frozen SHA Merkle suite a published proof commits to"),
    ("crates/sparq-vc/**", "verifiable credentials"),
    ("crates/sparq-canon/**", "RDF canonicalisation — every commitment is taken over its output"),
    ("crates/sparq-query-protocol/**", "the query/proof wire protocol"),
    ("crates/sparq-mpc/**", "the multi-party computation protocols"),
    ("zk/**", "the detached evaluator and its guests"),
    # -- what decodes bytes nobody in this repo wrote --------------------------
    ("crates/sparq-hdt/**", "a binary archive format decoded from untrusted bytes"),
    ("crates/sparq-parse/**", "compressed result frames decoded from untrusted bytes"),
    ("crates/sparq-jsonld/**", "the JSON-LD document pipeline"),
    ("crates/sparq-shaclc/**", "the SHACL compact-syntax parser"),
    ("crates/sparq-terse/**", "the shorthand transpiler that emits SPARQL"),
    # -- what carries bytes to and from somewhere else -------------------------
    ("crates/sparq-http3/**", "the HTTP/3-over-QUIC transport bridge"),
    ("crates/sparq-fedclient/**", "outbound federated fetches to remote endpoints"),
    ("crates/sparq-serve/**", "the serving core's snapshot ring"),
    ("crates/sparq-mcp/**", "an exposed protocol server"),
    # -- what redefines what "green" means for every crate --------------------
    ("Cargo.toml", "workspace members, shared dependency versions, lints and profiles"),
    ("*/Cargo.toml", "a crate manifest: features are unified over the whole build"),
    ("Cargo.lock",
     "resolved dependency versions feed every build and are attributable to no crate"),
    ("rust-toolchain", "the compiler pin affects all codegen"),
    ("rust-toolchain.toml", "the compiler pin affects all codegen"),
    (".cargo/**", "global rustflags, registries and build config"),
    ("vendor/**", "a vendored crate is built into the graph the whole workspace resolves"),
    # -- the selection itself, and the runner config it drives ---------------
    (".github/workflows/ci-fast.yml", "the required check's own definition"),
    (".github/workflows/ci-main.yml", "the same suite's post-merge definition"),
    (".github/actions/zk-exact-setup/**", "the local action a step of this job runs"),
    ("scripts/ci_fast_scope.py", "this selector"),
    ("scripts/ci_select.py", "the affected-set selector underneath"),
    ("scripts/ci_exact_evaluator_*.py", "the evaluator-leg selector and its evidence writer"),
    ("scripts/ci_audit_inputs.py", "the out-of-crate-input audit the selection rests on"),
    ("scripts/unsafe-gate.py", "the unsafe register and count ratchet"),
    ("scripts/fetch-conformance.sh", "the pinned W3C suite fetch the ratchet reads"),
    ("scripts/ci-free-disk.sh", "the disk the full tier's build needs"),
    ("scripts/lib/fetch-retry.sh", "the retry helper that fetch sources"),
    ("scripts/tests/test_ci_exact_evaluator_paths.py", "a wiring test this job runs"),
    ("scripts/tests/_workflow_trigger_paths.py", "that wiring test's own helper module"),
    ("ci/path-ownership.toml", "the ownership map the selection reads"),
    (".config/nextest.toml", "the test-runner profiles, including the slow list"),
]

#: THE RULE FOR A NEW CRATE. A crate whose role touches access control, authentication,
#: cryptography or key handling, sessions, stored bytes, or the network — anything it
#: parses, serves, fetches or persists — belongs on the list above BEFORE it merges, as a
#: whole-crate entry with its reason. Everything else is quick by default: its own tests
#: and the clippy pass run, and the nightly workspace suites are the backstop.
#: test_ci_fast_scope.py asserts that every crate matching the LWS, ZK and policy families
#: is covered, so a new crate in one of those families cannot be forgotten.

# ---------------------------------------------------------------------------
# THE CI-ONLY ROOTS. `.github/**`, `scripts/**`, `deny.toml` and `supply-chain/**` are
# unconditional full-run triggers in `ci_select._FULL_TRIGGERS`, which this file leaves
# exactly as it is — every other workflow reads that table. For THIS check they are
# over-broad: a workflow- or script-only pull request is the commonest no-Rust change
# after prose, and almost nothing under those roots is read by this job or by any crate.
# `deny.toml` and `supply-chain/**` are cargo-deny and cargo-vet configuration; this job
# runs neither (supply-chain.yml does, on its own trigger).
#
# A path under one of these roots has no Rust effect for this check when ALL of:
#   1. it is not on `_FULL_TIER` above, which names this workflow, the local action a
#      step of it runs, every script it runs plus what those import, and the nextest
#      config. test_ci_fast_scope.py re-derives that set FROM ci-fast.yml and reds if a
#      step ever runs a script the list omits, so the list cannot silently fall behind;
#   2. no crate reads it. A crate read of a path under these roots must be declared in
#      ci/path-ownership.toml, and scripts/ci_audit_inputs.py no longer accepts "it is a
#      full-run trigger" as the proof for them — an undeclared read is a finding. A
#      declared path is NOT inert here, so the check keeps running everything for it;
#   3. nothing about the path is uncertain: a `safe = true` verdict is the map's own
#      proof of inertness, any other verdict, any reader and any error means full.
# ---------------------------------------------------------------------------
_CI_ONLY_ROOTS = ("deny.toml", "supply-chain/", ".github/", "scripts/")


def _under_ci_only_root(path: str) -> bool:
    return any(path == root.rstrip("/") or path.startswith(root) if root.endswith("/")
               else path == root for root in _CI_ONLY_ROOTS)


def _evaluator_input(path: str) -> bool:
    """Does the evaluator-leg selector count `path` among its own inputs?

    That leg's steps are keyed on `role`, not on the tier, so a path it reacts to still
    sets up toolchains and builds — it is not inert here however little Rust it looks
    like. Read from that selector rather than copied, so its list stays the one place.
    """
    ep = ci_exact_evaluator_paths
    return path.startswith(ep.EXACT_PREFIXES) or path in ep.EXACT_FILES


def ci_only_inert(path: str, map_entries: list[dict]) -> bool:
    """Is `path` a CI-only path proven to leave every Rust build and test here alone?

    Fail-closed in every direction: a path outside the roots, on the full-tier list, an
    input of the evaluator leg, an input of the guards this job runs, attributed to a
    crate, or carrying an additional reader is NOT inert.
    """
    if not _under_ci_only_root(path) or full_tier_match(path) is not None:
        return False
    if _evaluator_input(path) or path.startswith(_GUARD_INPUTS):
        return False
    verdict = ci_select.apply_ownership_map(path, map_entries)
    if verdict is not None and verdict[0] != "safe":
        return False
    return not ci_select.additional_readers(path, map_entries)


def full_tier_match(path: str) -> str | None:
    """The reason `path` is on the full-tier list, or None.

    FIRST MATCH WINS. `fnmatchcase` (never the case-folding `fnmatch`), whose `*` crosses
    `/`, so `crates/sparq-zk*/**` covers `crates/sparq-zk-compose/src/lib.rs` and
    `*/Cargo.toml` covers every crate manifest at any depth.
    """
    for pattern, reason in _FULL_TIER:
        if pattern.endswith("/**"):
            root = pattern[:-3]
            hit = fnmatch.fnmatchcase(path, root) or fnmatch.fnmatchcase(path, root + "/*")
        else:
            hit = fnmatch.fnmatchcase(path, pattern)
        if hit:
            return reason
    return None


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

    Parsed with a regex rather than tomllib so the one file both nextest and this
    selector read needs no third-party dependency on any runner.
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
    #: The diff, or None when there is no trustworthy one (then every step runs).
    paths: list[str] | None = None

    @property
    def scope(self) -> list[str]:
        """The crates this plan may test: the closure in `full`, the diff in `quick`."""
        return self.affected if self.tier == "full" else self.changed

    def touches(self, prefixes: tuple[str, ...]) -> bool:
        """Does the diff reach one of `prefixes`? An unknown diff reaches everything."""
        if self.paths is None:
            return True
        return any(p == x.rstrip("/") or p.startswith(x) if x.endswith("/") else p == x
                   for p in self.paths for x in prefixes)


def everything(reason: str) -> Plan:
    """The whole set, derived from no metadata at all (see the module docstring).

    `changed` is the nextest set and `affected` the whole of `EVERYTHING`, which is what
    `outputs()` reads for the legs with a command line of their own, so this runs exactly
    what a push to main runs: the core crates and sparq-reason under nextest, the SAML
    pass, the slow list, the Merkle parity, the zkRDF pair and the W3C ratchet.
    """
    return Plan("full", True, reason, sorted(NEXTEST_TODAY), list(EVERYTHING), None)


def _diff_paths(root: Path, base: str | None = None) -> list[str]:
    """The paths this change brings to the base branch.

    On a pull request GitHub checks out a two-parent TEST MERGE and `GITHUB_SHA` is that
    merge, so the diff is first-parent..HEAD; anything else is not the checkout this
    selector was written for and takes `everything()`. `--base <ref>` is the local mode
    and diffs that ref's merge base instead.
    """
    if base is not None:
        merge_base = subprocess.run(["git", "merge-base", base, "HEAD"], cwd=root,
                                    check=True, capture_output=True, text=True).stdout.strip()
        return ci_select.git_changed_paths(merge_base, "HEAD", str(root))
    line = subprocess.run(
        ["git", "rev-list", "--parents", "-n", "1", "HEAD"],
        cwd=root, check=True, capture_output=True, text=True,
    ).stdout.split()
    if len(line) != 3 or line[0] != os.environ.get("GITHUB_SHA"):
        raise ci_select.SelectorError("HEAD is not this run's two-parent test merge")
    return ci_select.git_changed_paths(line[1], "HEAD", str(root))


def _shadows_stdlib(paths: list[str]) -> str | None:
    """A `scripts/*.py` named like a standard-library module, or None.

    `python3 scripts/<x>.py` puts `scripts/` first on the import path, so such a file
    changes what this selector's own imports resolve to. ci-fast.yml runs the base copy
    under `python3 -I` so it cannot be the one affected, and this makes the file visible
    instead of merely harmless: the whole set runs and the diff says why.
    """
    for p in paths:
        parts = p.split("/")
        if len(parts) == 2 and parts[0] == "scripts" and p.endswith(".py"):
            if parts[1][:-3] in sys.stdlib_module_names:
                return p
    return None


def plan(root: Path = ROOT, base: str | None = None) -> Plan:
    """The tier for this change. Every uncertainty answers `everything()`."""
    event = os.environ.get("GITHUB_EVENT_NAME", "")
    if base is None and event != "pull_request":
        # merge_group is the queue's own ref: the whole set, every time. Any other event
        # is not a shape this selector knows, which is itself an uncertainty.
        return everything(f"{event or 'unknown'} event: the whole set runs")
    try:
        if base is None and os.environ.get("GITHUB_BASE_REF") != "main":
            return everything("not a pull request into main: its result would stay on the "
                              "commit after a retarget")
        paths = _diff_paths(root, base)
        if not paths:
            return everything("empty diff")
        # BEFORE anything is taken off the diff: a `scripts/<stdlib name>.py` the diff ADDS
        # is imported instead of the standard library by everything this job runs from that
        # directory, and the inert filter below would drop it as an unread script.
        if (shadow := _shadows_stdlib(paths)) is not None:
            return everything(f"{shadow} shadows a standard-library module")
        ownership = ci_select.load_ownership_map(str(root / "ci/path-ownership.toml"))
        # CI-ONLY paths come off the diff FIRST (see _CI_ONLY_ROOTS): each one is proven
        # to be read neither by this job nor by any crate, so it changes no Rust build or
        # test here. Dropping them before the selector also stops one of them widening a
        # mixed diff to the full tier through `ci_select`'s broader trigger table.
        kept = [p for p in paths if not ci_only_inert(p, ownership)]
        if not kept:
            return Plan("none", False,
                        "no Rust effect: only CI paths this job and every crate ignore",
                        paths=paths)
        forced = next(((p, why) for p in kept if (why := full_tier_match(p))), None)
        # A manifest or a vendored crate is the case where the dependency graph itself is
        # what changed: features unify over the whole build, so the closure that graph
        # reports is not evidence about what this diff can reach.
        if forced and (forced[0].endswith("Cargo.toml") or forced[0].startswith("vendor/")):
            return everything(f"{forced[0]}: {forced[1]}")
        # The NO-RUST decision comes next and still reads PATHS ONLY — `classify_change`
        # takes no cargo metadata by design — so a prose / orchestration / deploy-only
        # diff never reaches `cargo metadata` and the job installs no toolchain, restores
        # no cache and runs no cargo at all. An inert class is exactly the proof ci.yml,
        # feature-matrix.yml and codeql.yml already skip their whole Rust matrix on.
        change_class = ci_select.classify_change(kept, ownership)
        if not forced and change_class in ci_select._INERT_CLASSES:
            return Plan("none", False, f"no Rust effect: {change_class}", paths=paths)
        selection = ci_select.select(kept, ci_select.load_metadata(None, str(root)), ownership)
        changed = sorted(set(selection.changed_crates) & set(selection.all_members))
        if selection.mode != "selected":
            return everything(selection.reason)
        if forced:
            return Plan("full", True,
                        f"{forced[0]} is on the full-tier list ({forced[1]})",
                        changed, selection.affected, paths)
        if not changed and not selection.affected:
            return Plan("none", False, f"no Rust effect: {selection.reason}", paths=paths)
        return Plan("quick", True, f"quick tier: {selection.reason}",
                    changed, selection.affected, paths)
    except Exception as exc:  # fail closed: an error never narrows the check
        return everything(f"selection failed: {exc}")


def _packages(crates: list[str]) -> str:
    return " ".join(f"-p {crate}" for crate in crates)


def _filterset(crates: list[str]) -> str:
    return " + ".join(f"package(={crate})" for crate in crates)


def _widen(crates: set[str]) -> set[str]:
    """The FULL tier's package set: the whole core set once any core crate is in it.

    Cargo unifies features over the packages on one command line, so a narrower set can
    resolve a dependency's features differently from the workspace build. The full tier
    pays for the whole core set to keep that question out of it; the quick tier does not,
    which is one of the things docs/branch-protection.md records it as giving up.
    """
    return crates | set(CORE_CRATES) if crates & set(CORE_CRATES) else crates


def outputs(p: Plan, root: Path = ROOT) -> dict[str, str]:
    """Every step output ci-fast.yml's single `ci-fast` job reads.

    Raises when the full tier has nothing to lint or test. A full tier is what this check
    answers with whenever it cannot prove a narrower set is enough, so a full tier that
    runs no clippy and no tests is not a conservative answer — it is a green check over an
    empty command line, which is the one failure mode this selector may not have.
    """
    scope = set(p.scope)
    # clippy: the affected crates among today's set, plus any directly changed member
    # outside it. EXCLUDED, and left to ci.yml's nightly `clippy --workspace`: a changed
    # path that is no workspace member at all (vendor/**, fuzz/, gui/src-tauri/, zk/** —
    # none can be named with `-p` here) and every non-host feature leg (the wasm32-target
    # clippy runs). Every workspace member does build on a plain Linux runner with its
    # default features — that is what ci.yml's `clippy --workspace --all-targets` is.
    clippy: set[str] = set()
    if p.rust:
        clippy = (set(p.affected) & NEXTEST_TODAY) | set(p.changed)
        if p.tier == "full":
            clippy = _widen(clippy)
    # nextest: in `full` always BUILD the whole core package set, as this check does
    # today — a smaller set resolves different dependency features — and narrow with -E.
    if p.tier == "full":
        tested = ((set(p.affected) & NEXTEST_TODAY)
                  | (set(p.changed) - NEXTEST_TODAY - DEDICATED))
    else:
        tested = set(p.changed) - DEDICATED
    tested_sorted = sorted(tested)
    if not tested:
        packages: list[str] = []
        expression = ""
    elif p.tier == "full":
        packages = sorted(_widen(tested))
        expression = f"({_filterset(tested_sorted)}) and not ({slow_filterset(root)})"
    else:
        packages = tested_sorted
        expression = _filterset(tested_sorted)  # profile.quick's default-filter drops the slow list
    if p.tier == "full" and not (clippy and packages):
        raise ci_select.SelectorError(
            f"full tier with nothing to run (clippy={sorted(clippy)}, packages={packages}): "
            f"a full tier means the narrow set could not be proven enough, so an empty "
            f"command line here would be a green check that ran nothing. Reason was: {p.reason}")
    # The guard suites and the input audit cost seconds, but they are not free, and a
    # prose-only pull request has nothing for them to check: nothing they read changed,
    # and the push to main runs all of them on every merge.
    guards = p.tier == "full" or p.touches(_GUARD_INPUTS)
    return {
        "tier": p.tier,
        "rust": str(p.rust).lower(),
        "profile": "ci" if p.tier == "full" else "quick",
        "clippy": _packages(sorted(clippy)),
        "clippy_any": str(bool(clippy)).lower(),
        "packages": _packages(packages),
        # `cargo test --doc` needs a library to have doctests in: naming a member without
        # one exits non-zero with "no library targets found in package".
        "doc_packages": _packages([c for c in packages if c not in NO_DOCTESTS]),
        "filterset": expression,
        "tests_any": str(bool(packages)).lower(),
        # The slow list as a filterset, for a leg that has no `filterset` of its own.
        "slow": slow_filterset(root),
        # Legs with their own command line, each keyed on one crate as today.
        # The SAML CLIPPY leg builds the second feature set on either tier; the SAML TEST
        # leg repeats the whole sparq-lws-core suite under it and is full-tier only —
        # every path the SAML suite is about is itself on the full-tier list.
        "lws_saml": str("sparq-lws-core" in scope).lower(),
        "lws_saml_tests": str(p.tier == "full" and "sparq-lws-core" in scope).lower(),
        "durable": str(p.tier == "full" and "sparq-lws-core" in scope).lower(),
        "merkle": str("sparq-merkle-suite" in scope).lower(),
        "zkrdf": str("sparq-zkrdf" in scope).lower(),
        # The W3C ratchet keys on the REVERSE CLOSURE in both tiers, exactly as this
        # check does today, so an engine change still runs it in the quick tier.
        "conformance": str("sparq-conformance" in set(p.affected)).lower(),
        # The unsafe register's own inputs, from this diff rather than a second filter.
        "unsafe_register": str(p.touches(_UNSAFE_INPUTS)).lower(),
        "guards": str(guards).lower(),
        # The input audit shells out to `cargo metadata`, which with a pinned
        # rust-toolchain.toml is itself a toolchain install — exactly what a diff with no
        # Rust effect may not pay for. It keys on `rust` alone, which costs nothing: what
        # it reads is crate sources and the ownership map, and every one of those is a
        # Rust path or on the full-tier list, so a change to any of them has rust=true.
        # (`ci-main.yml`'s `lint` job runs it after every merge regardless.)
        "audit": str(p.rust).lower(),
    }


#: What to run locally for a tier, printed by `--base`. One line per step the job runs.
def _local_commands(values: dict[str, str]) -> list[str]:
    out = []
    if values["clippy_any"] == "true":
        out.append(f"cargo clippy {values['clippy']} --all-targets -- -D warnings")
    if values["lws_saml"] == "true":
        out.append("cargo clippy -p sparq-lws-core --features authn-saml --all-targets -- -D warnings")
    if values["tests_any"] == "true":
        out.append(f"cargo nextest run {values['packages']} --profile {values['profile']} "
                   f"--no-fail-fast -E \"{values['filterset']}\"")
    if values["doc_packages"]:
        out.append(f"cargo test {values['doc_packages']} --doc")
    if values["lws_saml_tests"] == "true":
        out.append("cargo nextest run -p sparq-lws-core --features authn-saml "
                   f"--profile {values['profile']} --no-fail-fast -E \"not ({values['slow']})\"")
    if values["durable"] == "true":
        out.append("cargo test -p sparq-lws-core --test durable_restart --test backup_restore"
                   " --no-fail-fast -- --test-threads=1")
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
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = _parse_args(argv)
    root = Path(args.repo_root).resolve() if args.repo_root else ROOT
    p = everything(args.everything) if args.everything else plan(root, args.base)
    values = outputs(p, root)
    print(f"{p.reason}\ntier={p.tier} rust={p.rust}")
    print(f"directly changed: {' '.join(p.changed) or 'none'}")
    print(f"affected: {' '.join(p.affected) or 'none'}")
    if args.base:
        print("\nrun locally:")
        print("\n".join(f"  {line}" for line in _local_commands(values)) or "  nothing")
        return 0
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as fh:
        fh.writelines(f"{key}={value}\n" for key, value in values.items())
    return 0


if __name__ == "__main__":
    sys.exit(main())
