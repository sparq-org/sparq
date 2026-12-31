#!/usr/bin/env python3
# Gate G3 — new-bench->registry+dashboard (bead sq-ncvq.6, epic sq-ncvq).
#
# The PROACTIVE / merge-time half of the maintenance flow-on system
# (research/maintenance-flow-on-automation-design.md §2.1, gate G3). Sibling of
# scripts/gate-new-crate.py (G1) + scripts/gate-api-skill.py (G2). The reactive
# engine (scripts/flow-on.py, rule `new-bench-dashboard-row`) mints a follow-on
# ISSUE after a PR merges; THIS gate flags the gap BEFORE merge so a new bench
# suite never lands invisible to the registry + capability dashboard.
# Crate coverage is checked on the entire tree, even when only Cargo.toml changed.
#
# sq-ncvq.10 doc-sync: this gate is the "Enforced by: **G3**" cell of
# the "new bench suite" row in the AGENTS.md "Post-batch re-evaluation checklist"
# table (alongside the reactive `flow-on:new-bench-dashboard-row` rule). That
# table row and this docstring are the two halves of the same rule — change one
# and update the other; the divergence is what sq-ncvq.10 exists to prevent.
#
# RULE (G3): when a PR introduces a NEW bench suite — either
#   (T1) a NEW `[[benchmark]]` id in bench/benchmarks.d/ (an id present at HEAD
#        but not at the base ref), OR
#   (T2) a NEW `bench/<suite>/` directory (a file added under a suite dir that did
#        not exist at the base ref),
# then that suite must be
#   (a) REGISTERED in bench/benchmarks.d/ — a `[[benchmark]]` entry whose `id`
#       (T1, registered by construction) or whose `source`/`invoke`/`dataset`
#       references `bench/<suite>/` (T2); AND
#   (b) for a CAPABILITY suite, either PROMOTED on the dashboard — its id or family
#       token appears in the FEATURED_SUITES block of bench/dashboard/dashboard.js —
#       OR explicitly flagged `featured = false` in its bench/benchmarks.d/ entry
#       (the design's documented escape hatch).
#
# ESCAPE HATCH (design §2.1): `featured = false` on the benchmark's TOML entry
# marks it an intentionally-unfeatured suite (internal harness / micro-bench /
# external-cost / spike), exempt from the dashboard-row requirement (b). The
# registry requirement is never waived — a suite must always be catalogued.
#
# NON-CAPABILITY FAMILIES are exempt from (b) by default (mirrors
# scripts/drift-scan.py::DASHBOARD_EXEMPT_FAMILIES + the `sparq-bench` harness
# prefix): the CLI query-suite runners, the hw/ci probes, the serve/memtier
# spikes, the external-cost wikidata suites, and the parse/compress micro-benches
# that feed the ingest harness rather than standing as a capability card. They
# still must be REGISTERED (a), just not featured.
#
# G3 is HEURISTIC (path/id based) and — per design §2.1 — starts ADVISORY: a
# false positive is a nag, not a block, until tuned. Run with --advisory for the
# soft-launch (always exit 0, report only).
#
# DIFF SOURCE (CI): the PR's changed/added files + the ids registered at the base ref
#   git diff --name-status origin/<base>...HEAD     (added bench/<suite>/ dirs)
#   bench_registry.suite_ids_at(origin/<base>)      (base ids, to diff vs HEAD)
# In tests / --dry-run every git/disk fact is injected via fixtures + overrides,
# so the evaluate() core is fully hermetic (no live git, no network). stdlib-only.
#
# Usage:
#   check-new-bench-registered.py                     # CI: diff vs origin/<base>
#   check-new-bench-registered.py --base main         # override base ref
#   check-new-bench-registered.py --advisory          # soft-launch (never exit 1)
#   check-new-bench-registered.py --dry-run --changed-files f.txt --base-ids ids.txt
#       # hermetic: added files from f.txt, base ids from ids.txt

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

if __spec__ and __spec__.parent:
    from .lib.bench_registry import (
        REGISTRY, RegistryError, load_registry, package_info, registered_crates, suite_ids_at)
else:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    try:
        from lib.bench_registry import (
            REGISTRY, RegistryError, load_registry, package_info, registered_crates, suite_ids_at)
    finally:
        sys.path.pop(0)

REPO_ROOT = Path(__file__).resolve().parent.parent
BENCH_REGISTRY = REPO_ROOT / REGISTRY
DASHBOARD_JS = REPO_ROOT / "bench" / "dashboard" / "dashboard.js"

# A line in a status-prefixed diff: "A\tpath", "M\tpath", "R100\told\tnew", etc.
_STATUS_RE = re.compile(r"^([A-Z])\d*\t(.*)$")

# A bench suite DIR token: a single path component under bench/ — letters,
# digits, dot, underscore, hyphen (NO spaces/quotes). Used to extract `<suite>`
# from a `bench/<suite>/` reference that may sit inside a multi-word `invoke`
# command string, so we never capture trailing shell text.
_SUITE_TOKEN = r"[A-Za-z0-9._-]+"
_BENCH_DIR_RE = re.compile(rf"\bbench/({_SUITE_TOKEN})/")

# Bench FAMILIES (the leading `bench/<suite>/` token) that the design (§5.D)
# accepts as intentionally unfeatured on the capability dashboard — kept in
# lock-step with scripts/drift-scan.py::DASHBOARD_EXEMPT_FAMILIES. Such a suite
# must still be REGISTERED, but it is exempt from the dashboard-row requirement
# (b) WITHOUT needing a `featured = false` flag.
NONCAPABILITY_SUITE_FAMILIES = frozenset(
    {
        "cli",  # CLI query-suite runners (cli-bench-*, cli-ingest, …)
        "src",  # bench/src — the sparq-bench harness sources, not a suite dir
        "hw",  # hardware probe (hw-bench)
        "ci",  # CI harness (ci-bench, ci-bench-ec2)
        "serve",  # serve spike (research SPIKE, not a maintained suite)
        "memtier",  # memtier spike
        "wikidata",  # external-cost suites (wikidata-8b) — acceptably unfeatured
        "parse",  # parse-baseline micro-bench feeds the ingest harness
        "compress",  # compression micro-bench, not a capability card
        "competitor",  # competitor-gather plumbing, not a suite
        "dashboard",  # the dashboard itself, not a measured suite
    }
)


# --------------------------------------------------------------------------- #
# Diff parsing (mirrors gate-new-crate.py exactly so the two gates agree)
# --------------------------------------------------------------------------- #
def parse_status_lines(lines: list[str]) -> tuple[list[str], list[str]]:
    """Split a `git diff --name-status`-style list into (changed, added).

    Each line is either "<STATUS>\t<path>" (or "<STATUS>\t<old>\t<new>" for
    renames/copies) or a bare path (a generic change, NOT provably added).
    Adds, copies and renames all create a destination path."""
    changed: list[str] = []
    added: list[str] = []
    for raw in lines:
        line = raw.rstrip("\r\n")
        if not line.strip():
            continue
        m = _STATUS_RE.match(line)
        if m:
            status, rest = m.group(1), m.group(2)
            path = rest.split("\t")[-1]  # rename/copy dest is the last field
            changed.append(path)
            if status in ("A", "C", "R"):
                added.append(path)
        else:
            changed.append(line)
    return changed, added


def _normalize_base(base: str) -> str:
    """Accept a bare branch ('main'), a full ref ('refs/heads/main', as
    merge_group.base_ref supplies) or an origin/* ref and return the
    remote-tracking ref to diff against ('origin/main')."""
    base = base.strip()
    if base.startswith("refs/heads/"):
        base = base[len("refs/heads/") :]
    if base.startswith("origin/") or base == "HEAD":
        return base
    return f"origin/{base}"


def git_diff(base: str) -> tuple[list[str], list[str]]:
    """Return (changed, added) from git vs the base ref using a 3-dot diff."""
    ref = _normalize_base(base)
    try:
        out = subprocess.run(
            ["git", "diff", "--name-status", "-z", f"{ref}...HEAD"],
            cwd=REPO_ROOT,
            capture_output=True,
            text=True,
            check=True,
        ).stdout
    except subprocess.CalledProcessError as e:  # pragma: no cover - CI-only path
        sys.stderr.write(f"error: git diff failed: {e.stderr}\n")
        sys.exit(2)
    # With -z, a rename or copy has two path fields. Keep the destination.
    fields = iter(out.rstrip("\0").split("\0") if out else [])
    changed, added = [], []
    for status in fields:
        if status[0] in ("C", "R"):
            next(fields)
        path = next(fields)
        changed.append(path)
        if status[0] in ("A", "C", "R"):
            added.append(path)
    return changed, added


def git_base_bench_suites(base: str) -> set[str]:
    """The set of `bench/<suite>/` dirs that already existed at the base ref.

    Without this, a file merely ADDED inside a PRE-EXISTING suite dir would be
    mis-read as a brand-new suite (a false positive). We list the base tree under
    bench/ and collect each immediate child component."""
    ref = _normalize_base(base)
    try:
        out = subprocess.run(
            ["git", "ls-tree", "-r", "-z", "--name-only", f"{ref}", "bench/"],
            cwd=REPO_ROOT,
            capture_output=True,
            text=True,
            check=True,
        ).stdout
    except subprocess.CalledProcessError as e:
        sys.stderr.write(f"error: git ls-tree failed: {e.stderr}\n")
        sys.exit(2)
    suites: set[str] = set()
    for line in out.split("\0"):
        m = re.match(rf"^bench/({_SUITE_TOKEN})/", line)
        if m:
            suites.add(m.group(1))
    return suites


# --------------------------------------------------------------------------- #
# Registry introspection.
# --------------------------------------------------------------------------- #
def _read(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8")
    except OSError:
        return ""


def crate_coverage(root: Path, registry: dict) -> list[str]:
    """Check explicit ownership in both directions, independent of the diff."""
    workspace = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]
    paths = {p for pattern in workspace["members"] for p in root.glob(pattern)}
    for pattern in workspace.get("exclude", []):
        paths.difference_update(root.glob(pattern))
    members = dict(package_info(p / "Cargo.toml", root) for p in paths)
    published = {name for name, publish in members.items() if publish}
    covered, errors = registered_crates(registry, set(members))
    for name in sorted(published - covered):
        errors.append(f"{name} needs a benchmark with status ok or a reason in [crate_exemptions]")
    return errors


def registry_blocks(registry: dict) -> list[dict[str, object]]:
    """For each registered suite the fields we care about: its id, the joined text of
    source/invoke/dataset/records_to (for dir↔entry mapping) and whether
    `featured = false` is set.

    Keys: {'id': str, 'refs': str, 'featured_false': bool}."""
    return [
        {
            "id": suite["id"],
            "refs": " ".join(
                str(value)
                for field, value in suite.items()
                if field in ("source", "invoke", "dataset", "records_to")
            ),
            "featured_false": suite.get("featured") is False,
        }
        for suite in registry["benchmark"]
    ]


def block_for_suite(
    blocks: list[dict[str, object]], suite: str
) -> dict[str, object] | None:
    """The registry block whose refs reference `bench/<suite>/`, or None. Several can:
    one named after the directory comes before a suite that only reads from it."""
    needle = re.compile(rf"\bbench/{re.escape(suite)}/")
    hits = [b for b in blocks if needle.search(str(b["refs"]))]
    named = [b for b in hits if f"{b['id']}-".startswith(f"{suite}-")]
    return next(iter(named or hits), None)


def suite_for_block(block: dict[str, object]) -> str | None:
    """The first `bench/<suite>/` dir token a registry block references, or None.
    Restricted to a valid dir-name token so a multi-word `invoke` command never
    leaks shell text into the captured suite name."""
    m = _BENCH_DIR_RE.search(str(block.get("refs", "")))
    return m.group(1) if m else None


def block_for_id(
    blocks: list[dict[str, object]], bid: str
) -> dict[str, object] | None:
    for b in blocks:
        if b["id"] == bid:
            return b
    return None


# --------------------------------------------------------------------------- #
# Dashboard (FEATURED_SUITES) introspection.
# --------------------------------------------------------------------------- #
def dashboard_featured_text(text: str) -> str:
    """The FEATURED_SUITES array body, lowercased (matched textually — the file
    is JS, not data we should eval). '' if the block is absent."""
    # Keep quoted strings intact, including URLs inside them.
    text = re.sub(r"""'(?:\\.|[^'\\])*'|"(?:\\.|[^"\\])*"|//[^\n]*|/\*.*?\*/""",
                  lambda m: " " if m[0].startswith("/") else m[0], text, flags=re.S)
    m = re.search(r"\bFEATURED_SUITES\s*=\s*\[(.*?)\];", text, re.DOTALL)
    return (m.group(1) if m else "").lower()


def is_featured(featured_text: str, bid: str, family: str) -> bool:
    """True iff the suite's id OR its family token appears in the FEATURED_SUITES
    block. Loose by design (the JS matcher itself matches on aliases/tokens) —
    G3 flags whole FAMILIES with no promotion, not the exact JS alias logic."""
    if not featured_text:
        return False
    # Token forms the dashboard aliases use: `deep-taxonomy`, `deeptax`, `deep taxonomy`.
    candidates = {
        bid.lower(),
        family.lower(),
        family.replace("-", " ").lower(),
        family.replace("-", "").lower(),
    }
    return any(c and c in featured_text for c in candidates)


# --------------------------------------------------------------------------- #
# Suite detection from the diff.
# --------------------------------------------------------------------------- #
def suite_family(suite: str) -> str:
    """The leading slug token of a suite dir name (e.g. `zk` for `zk-compose`,
    `qlever` for `qlever-100m`) — the unit the dashboard features."""
    return suite.split("-", 1)[0]


def added_bench_suites(added: list[str], base_suites: set[str]) -> list[str]:
    """Suite dirs introduced by the diff: a file added under `bench/<suite>/`
    whose `<suite>` dir did not exist at the base ref. Stable, de-duplicated.
    The registry's own directory is not a suite."""
    out: list[str] = []
    seen: set[str] = set()
    for p in added:
        m = re.match(rf"^bench/({_SUITE_TOKEN})/", p)
        if not m:
            continue
        suite = m.group(1)
        if suite in base_suites or suite in seen or f"bench/{suite}" == REGISTRY:
            continue
        seen.add(suite)
        out.append(suite)
    return out


def new_registry_ids(registry: dict, base_ids: set[str]) -> list[str]:
    """Benchmark ids present at HEAD but not at the base ref (newly registered)."""
    return [s["id"] for s in registry["benchmark"] if s["id"] not in base_ids]


# --------------------------------------------------------------------------- #
# Core evaluation (pure: every git/disk fact is an argument or override).
# --------------------------------------------------------------------------- #
def evaluate(
    added: list[str],
    *,
    registry: dict,
    base_ids: set[str],
    featured_text: str,
    base_suites: set[str] | None = None,
) -> list[tuple[str, list[str]]]:
    """Return [(suite-or-id, [missing-reasons])] for every new bench suite that
    violates G3. An empty list means the gate PASSES.

    `added` is the diff's added-file list; `registry` is the loaded registry
    at HEAD; `base_ids` are the ids at base; `featured_text` is the lowercased
    FEATURED_SUITES body; `base_suites` is the set of suite dirs that already existed at base
    (so a file added to a pre-existing suite is not a 'new suite')."""
    base_suites = base_suites if base_suites is not None else set()
    head_blocks = registry_blocks(registry)
    violations: list[tuple[str, list[str]]] = []

    # De-dup so a suite reached via BOTH a new dir and a new id is reported once.
    seen: set[str] = set()

    def check(
        label: str,
        block: dict[str, object] | None,
        family: str,
        *,
        registered: bool,
    ) -> None:
        if label in seen:
            return
        missing: list[str] = []
        if not registered:
            missing.append(
                f"a registered [[benchmark]] entry in bench/benchmarks.d/ whose "
                f"source/invoke/dataset references bench/{label}/"
            )
        # Dashboard requirement only for capability suites.
        if family not in NONCAPABILITY_SUITE_FAMILIES:
            featured_false = bool(block and block.get("featured_false"))
            bid = str((block or {}).get("id", ""))
            if not featured_false and not is_featured(featured_text, bid, family):
                missing.append(
                    f"a FEATURED_SUITES row in bench/dashboard/dashboard.js for the "
                    f"`{family}` suite — OR `featured = false` in its "
                    f"bench/benchmarks.d/ entry if it is intentionally unfeatured"
                )
        if missing:
            seen.add(label)
            violations.append((label, missing))

    # (T2) New bench/<suite>/ directories.
    for suite in added_bench_suites(added, base_suites):
        block = block_for_suite(head_blocks, suite)
        check(suite, block, suite_family(suite), registered=block is not None)

    # (T1) New benchmark ids. A new id is registered by construction; we only
    # check the dashboard requirement. Key the report on the suite dir the id
    # references (so it de-dups against a T2 hit) when resolvable, else the id.
    for bid in new_registry_ids(registry, base_ids):
        block = block_for_id(head_blocks, bid)
        suite = suite_for_block(block) if block else None
        label = suite or bid
        family = suite_family(suite) if suite else suite_family(bid)
        check(label, block, family, registered=True)

    return violations


# --------------------------------------------------------------------------- #
# CLI
# --------------------------------------------------------------------------- #
def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description="G3 new-bench->registry+dashboard gate (sq-ncvq.6)."
    )
    ap.add_argument(
        "--base",
        default=os.environ.get("GATE_BASE_REF", "main"),
        help="base ref to diff against (origin/<base>); default 'main'.",
    )
    ap.add_argument(
        "--changed-files",
        help="hermetic input: a file of diff lines (status-prefixed or bare paths).",
    )
    ap.add_argument(
        "--base-ids",
        help="hermetic input: a file with the suite ids of the base ref, one per line.",
    )
    ap.add_argument(
        "--dry-run",
        action="store_true",
        help="never exit non-zero; print the verdict only (for local/testing).",
    )
    ap.add_argument(
        "--advisory",
        action="store_true",
        help="soft-launch: report violations but always exit 0.",
    )
    args = ap.parse_args(argv)

    if args.changed_files:
        lines = Path(args.changed_files).read_text(encoding="utf-8").splitlines()
        _, added = parse_status_lines(lines)
        # Hermetic mode: no base tree to list, so a file added under an existing
        # suite dir cannot be distinguished from a new one. Tests inject
        # base_suites via evaluate() directly when that distinction matters.
        base_suites: set[str] = set()
    else:
        _, added = git_diff(args.base)
        base_suites = git_base_bench_suites(args.base)

    try:
        registry = load_registry(BENCH_REGISTRY)
    except RegistryError as exc:
        print(f"G3 new-bench->registry+dashboard: FAIL — {REGISTRY}/ breaks its rules")
        print(exc)
        return 0 if args.advisory or args.dry_run else 1
    if args.base_ids is not None:
        base_ids = set(Path(args.base_ids).read_text(encoding="utf-8").split())
    else:
        base_ids = suite_ids_at(_normalize_base(args.base), REPO_ROOT)
    featured_text = dashboard_featured_text(_read(DASHBOARD_JS))

    violations = evaluate(
        added,
        registry=registry,
        base_ids=base_ids,
        featured_text=featured_text,
        base_suites=base_suites,
    )

    coverage_errors = crate_coverage(REPO_ROOT, registry)
    if not violations and not coverage_errors:
        print(
            "G3 new-bench->registry+dashboard: PASS — suites registered and published crates covered."
        )
        return 0

    print("G3 new-bench->registry+dashboard: FAIL")
    for error in coverage_errors:
        print(f"  {REGISTRY}: {error}")
    for label, missing in violations:
        print(f"\n  new bench suite `{label}` is missing:")
        for m in missing:
            print(f"    - {m}")
    if violations:
        print(
            "\nA new bench suite must be REGISTERED in bench/benchmarks.d/ and "
            "(if a capability suite) either added to FEATURED_SUITES in "
            "bench/dashboard/dashboard.js OR flagged `featured = false` in its toml "
            "entry (research/maintenance-flow-on-automation-design.md §2.1, gate G3)."
        )

    if args.advisory or args.dry_run:
        print("\n(advisory/dry-run: not failing the build)")
        return 0
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
