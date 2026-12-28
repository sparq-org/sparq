#!/usr/bin/env python3
"""What must the single required `ci-fast` job run for this pull request?

    ci_fast_scope.py            # writes the step outputs ci-fast.yml consumes

ONE place decides three things, in this order:

  1. ROLE. On a pull request this job IS the gate and runs the work itself
     (`role=gate`). On every other event (push to main, merge_group, dispatch) the
     workflow's own multi-job layout does the work and this job only reports their
     verdict (`role=aggregate`) — so every work output below is empty there. That is
     NOT a skip: ci-fast.yml's `ci-fast` job `needs:` every one of those jobs and
     fails unless each concluded `success` (pinned by test_ci_fast_scope.py).
  2. RUST. Can the diff affect any Rust build or test at all? Decided from PATHS and
     the CLOSURE layer alone (no crate is changed and none is affected), so a prose,
     orchestration, deploy-only or CI-only diff pays no toolchain, no cache and no
     cargo. CI-only means a `.github/**`, `scripts/**`, `deny.toml` or
     `supply-chain/**` path proven to be read neither by this job nor by any crate —
     see `_CI_ONLY_ROOTS`, which is this file's own narrower view of a trigger table
     `ci_select` keeps wide for every other workflow.
  3. TIER. `full` for the audited `_FULL_TIER` path list below and for every
     uncertainty; `quick` otherwise. `quick` tests the DIRECTLY CHANGED crates;
     `full` tests everything affected that this check tests today.

The selection underneath is `ci_select.py`'s and is unchanged: the reverse-dependency
closure of the changed crates plus the audited `ci/path-ownership.toml`. Anything it
cannot prove unaffected runs. Everything runs (tier `full`) for:
  - any `_FULL_TIER` path;
  - a changed crate manifest or vendored crate: features are unified over the whole
    build, so either can change code the dependency graph calls unaffected;
  - a pull request into any branch but main: its result stays on the commit when the
    pull request is retargeted to main;
  - a checkout that is not GitHub's two-parent test merge, an empty diff, and any error.
"""

from __future__ import annotations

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
_FULL_TIER: list[tuple[str, str]] = [
    # -- the storage substrate every evaluator and server reads ---------------
    ("crates/sparq-core/**",
     "store byte layout, the RDF parsers and the mmap/dict-spill unsafe surface"),
    ("crates/sparq-substrate/**",
     "the shared zero-overhead eval substrate the engine and every reasoner link"),
    # -- authentication, authorisation, access control, policy ----------------
    # Whole crates: nothing in them is anything else.
    ("crates/sparq-lws-authn/**", "authentication (Solid-OIDC / DPoP)"),
    ("crates/sparq-lws-authn-saml/**", "authentication (SAML)"),
    ("crates/sparq-lws-authn-openid/**", "authentication (OpenID Connect)"),
    ("crates/sparq-lws-authn-ssi/**", "authentication (SSI / DID)"),
    ("crates/sparq-policy/**", "the policy engine"),
    ("crates/sparq-trust/**", "the trust graph that admits principals"),
    ("crates/sparq-wac-oracle/**", "the Web Access Control decision oracle"),
    # The auth / ACL modules of the three crates that are only partly about it.
    ("crates/sparq-lws-core/src/auth.rs", "DPoP-bound Solid-OIDC authentication middleware"),
    ("crates/sparq-lws-core/src/auth_cache.rs", "the verified-access-token cache"),
    ("crates/sparq-lws-core/src/auth_wasm.rs", "the wasm authentication surface"),
    ("crates/sparq-lws-core/src/acl_cache.rs", "the parsed-ACL cache"),
    ("crates/sparq-lws-core/src/authz/**", "Web Access Control, ACP, ODRL and trust admission"),
    ("crates/sparq-lws-core/src/identity.rs", "provider-issued WebIDs — the identity host"),
    ("crates/sparq-lws-core/src/pop/**", "tiered proof-of-possession, the auth-confirmation dispatch"),
    ("crates/sparq-lws-core/src/lws/access.rs", "LWS access grants and access requests"),
    ("crates/sparq-lws-core/src/lws/authz_server.rs", "the LWS authorization server and its JWKS"),
    ("crates/sparq-lws-core/src/lws/tokens.rs", "LWS access tokens, validated on every request"),
    ("crates/sparq-lws-core/src/ldp/public_read_skip.rs",
     "the pre-crypto public-read skip: it bypasses the authorisation path"),
    ("crates/sparq-solid/src/authindex.rs", "the session auth view and the accessible-graph set"),
    ("crates/sparq-solid/src/credentials.rs", "the trusted verified-credential channel behind acp:vc"),
    ("crates/sparq-solid/src/decide.rs", "the per-resource WAC decision layer"),
    ("crates/sparq-solid/src/odrl_bridge.rs", "ODRL policy into the auth view"),
    ("crates/sparq-solid/src/odrl_enforce.rs", "ODRL policy enforcement"),
    ("crates/sparq-solid/src/pattern_scope.rs", "sub-named-graph result masking under an ODRL target"),
    ("crates/sparq-solid/src/trust_wire.rs", "trust-graph admission into the auth view"),
    ("crates/sparq-solid/src/wac_conformance.rs", "the WAC conformance oracle"),
    ("crates/sparq-server/src/access_audit.rs", "the structured access-decision audit sink"),
    ("crates/sparq-server/src/solid_authz.rs", "the server's Solid authorisation path"),
    ("crates/sparq-server/src/cors_config.rs", "the first-party CORS origin allowlist"),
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
    return (path.startswith(ep.EXACT_PREFIXES) or path in ep.EXACT_FILES
            or path.startswith(ep.PR_PREFIXES) or path in ep.PR_FILES)


def ci_only_inert(path: str, map_entries: list[dict]) -> bool:
    """Is `path` a CI-only path proven to leave every Rust build and test here alone?

    Fail-closed in every direction: a path outside the roots, on the full-tier list, an
    input of the evaluator leg, attributed to a crate, or carrying an additional reader
    is NOT inert.
    """
    if not _under_ci_only_root(path) or full_tier_match(path) is not None:
        return False
    if _evaluator_input(path):
        return False
    verdict = ci_select.apply_ownership_map(path, map_entries)
    if verdict is not None and verdict[0] != "safe":
        return False
    return not ci_select.additional_readers(path, map_entries)


def full_tier_match(path: str) -> str | None:
    """The reason `path` is on the full-tier list, or None.

    `fnmatchcase` (never the case-folding `fnmatch`), whose `*` crosses `/`, so
    `crates/sparq-zk*/**` covers `crates/sparq-zk-compose/src/lib.rs` and `*/Cargo.toml`
    covers every crate manifest at any depth.
    """
    for pattern, reason in _FULL_TIER:
        if pattern.endswith("/**"):
            root = pattern[:-3]
            if fnmatch.fnmatchcase(path, root) or fnmatch.fnmatchcase(path, root + "/*"):
                return reason
        elif fnmatch.fnmatchcase(path, pattern):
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
    """The slow list as one nextest filterset, e.g. `binary(a) + binary(b)`."""
    return " + ".join(entry["filter"] for entry in slow_tests(root))


@dataclass
class Plan:
    role: str  # "gate" (pull request) | "aggregate" (every other event)
    tier: str  # "none" | "quick" | "full"
    rust: bool
    reason: str
    changed: list[str] = field(default_factory=list)   # directly changed members
    affected: list[str] = field(default_factory=list)  # their reverse closure

    @property
    def scope(self) -> list[str]:
        """The crates this plan may test: the closure in `full`, the diff in `quick`."""
        return self.affected if self.tier == "full" else self.changed


def _diff_paths(root: Path) -> list[str]:
    """The paths GitHub's two-parent test merge brings to the base branch."""
    line = subprocess.run(
        ["git", "rev-list", "--parents", "-n", "1", "HEAD"],
        cwd=root, check=True, capture_output=True, text=True,
    ).stdout.split()
    if len(line) != 3 or line[0] != os.environ.get("GITHUB_SHA"):
        raise ci_select.SelectorError("HEAD is not this run's two-parent test merge")
    return ci_select.git_changed_paths(line[1], "HEAD", str(root))


def plan(root: Path = ROOT) -> Plan:
    event = os.environ.get("GITHUB_EVENT_NAME", "")
    if event != "pull_request":
        return Plan("aggregate", "none", False,
                    f"{event or 'unknown'} event: the per-job layout runs, this job reports it")
    members: list[str] = []
    try:
        if os.environ.get("GITHUB_BASE_REF") != "main":
            return Plan("gate", "full", True, "not a pull request into main: everything runs")
        paths = _diff_paths(root)
        if not paths:
            return Plan("gate", "full", True, "empty diff: everything runs")
        ownership = ci_select.load_ownership_map(str(root / "ci/path-ownership.toml"))
        # CI-ONLY paths come off the diff FIRST (see _CI_ONLY_ROOTS): each one is proven
        # to be read neither by this job nor by any crate, so it changes no Rust build or
        # test here. Dropping them before the selector also stops one of them widening a
        # mixed diff to the full tier through `ci_select`'s broader trigger table.
        paths = [p for p in paths if not ci_only_inert(p, ownership)]
        if not paths:
            return Plan("gate", "none", False,
                        "no Rust effect: only CI paths this job and every crate ignore")
        forced = next(((p, why) for p in paths if (why := full_tier_match(p))), None)
        # The NO-RUST decision comes first and reads PATHS ONLY — `classify_change`
        # takes no cargo metadata by design — so a prose / orchestration / deploy-only
        # diff never reaches `cargo metadata` and the job installs no toolchain, restores
        # no cache and runs no cargo at all. An inert class is exactly the proof ci.yml,
        # feature-matrix.yml and codeql.yml already skip their whole Rust matrix on.
        change_class = ci_select.classify_change(paths, ownership)
        if not forced and change_class in ci_select._INERT_CLASSES:
            return Plan("gate", "none", False, f"no Rust effect: {change_class}")
        selection = ci_select.select(paths, ci_select.load_metadata(None, str(root)), ownership)
        members = selection.all_members
        changed = sorted(set(selection.changed_crates) & set(members))
        if selection.mode != "selected":
            return Plan("gate", "full", True, f"everything runs: {selection.reason}",
                        changed, selection.affected)
        if forced:
            return Plan("gate", "full", True,
                        f"{forced[0]} is on the full-tier list ({forced[1]})",
                        changed, selection.affected)
        if not changed and not selection.affected:
            return Plan("gate", "none", False, f"no Rust effect: {selection.reason}")
        return Plan("gate", "quick", True,
                    f"quick tier: {selection.reason}", changed, selection.affected)
    except Exception as exc:  # fail closed: an error never narrows the check
        return Plan("gate", "full", True, f"selection failed, everything runs: {exc}",
                    [], members)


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
    """Every step output ci-fast.yml's single `ci-fast` job reads."""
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
    return {
        "role": p.role,
        "tier": p.tier,
        "rust": str(p.rust).lower(),
        "profile": "ci" if p.tier == "full" else "quick",
        "clippy": _packages(sorted(clippy)),
        "clippy_any": str(bool(clippy)).lower(),
        "packages": _packages(packages),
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
    }


def main() -> int:
    p = plan()
    values = outputs(p)
    print(f"{p.reason}\nrole={p.role} tier={p.tier} rust={p.rust}")
    print(f"directly changed: {' '.join(p.changed) or 'none'}")
    print(f"affected: {' '.join(p.affected) or 'none'}")
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as fh:
        fh.writelines(f"{key}={value}\n" for key, value in values.items())
    return 0


if __name__ == "__main__":
    sys.exit(main())
