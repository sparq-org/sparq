#!/usr/bin/env python3
# Out-of-crate-input audit for change-based CI test-selection.
# Bead sq-fmx4u.2 (epic sq-fmx4u). Design: research/change-based-test-selection.md
# §4.2 (the ownership map + its audit).
#
# WHY THIS EXISTS (the soundness hole it closes):
#   The selector (scripts/ci_select.py) may SKIP a crate C's tests when no path
#   in C's dependency closure changed. That is UNSOUND if C reads an input that
#   lives OUTSIDE its own crate dir — a fetched W3C corpus, a bench fixture, a
#   sibling crate's data file — because a change to that input would not be
#   attributed to C and C would be skipped even though its test outcome depends
#   on the input. This audit greps every crate's src/tests/benches/build.rs for
#   such out-of-crate reads and PROVES each one is covered:
#     * a repo-level input  => covered by a §4.1 full-run trigger, or by a
#       ci/path-ownership.toml `[[map]]` entry whose `crates` list names C. The
#       trigger is NOT a proof under the roots the required check may treat as
#       having no Rust effect — see _TRIGGER_IS_NOT_A_PROOF;
#     * a sibling-crate input (path under crates/<D>/, D != C) => covered iff C
#       is in the reverse-dependency closure of D (a change to D's dir already
#       runs C's tests).
#   Anything uncovered is a FINDING and the audit exits non-zero (fail-closed):
#   either the map must gain an entry, or the read is a genuine residual that
#   must be explicitly acknowledged below with a justification + a fix bead.
#
# It reuses ci_select.py (never edits it) for the map loader, the trigger table,
# the crate-prefix owner match, the metadata parse and the reverse closure.
#
# Usage:
#   ci_audit_inputs.py                          # real: cargo metadata + repo scan
#   ci_audit_inputs.py --metadata-file m.json   # hermetic metadata snapshot
#   ci_audit_inputs.py --repo-root DIR --map DIR/ci/path-ownership.toml
# Exit 0 == every out-of-crate input is covered; exit 1 == findings (printed);
# exit 2 == cargo metadata could not be loaded (fail-closed error, printed to stderr).
#
# Stdlib only (matches ci_select.py + the CI setup-python 3.12).

from __future__ import annotations

import argparse
import importlib.util
import os
import re
import sys
import tomllib
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath

_HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, _HERE)
from workspace_members import workspace_members  # noqa: E402


def _load_ci_select():
    """Import scripts/ci_select.py as a module WITHOUT editing it (DRY reuse)."""
    path = os.path.join(_HERE, "ci_select.py")
    spec = importlib.util.spec_from_file_location("ci_select", path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules.setdefault("ci_select", mod)
    spec.loader.exec_module(mod)
    return mod


cs = _load_ci_select()

# The crate sub-trees the audit greps (design §4.2: "src/tests/benches/build.rs").
# `examples/` is scanned only for COMPILE-time inputs: `cargo test -p C` compiles
# examples but never runs an example `main()`, so an example's runtime file read is
# not a test input. (An example carrying its own `#[test]` would live under tests/ by
# convention.)
_SCAN_SUBDIRS = ("src", "tests", "benches", "examples")
_SCAN_FILES = ("build.rs",)

# include!/include_str!/include_bytes! — target is relative to the SOURCE FILE's dir.
_INCLUDE_RE = re.compile(r"include(?:_str|_bytes)?!\s*[(\[{]\s*r?#*\"([^\"]+)\"")
# #[path = "..."] mod x; (also inside cfg_attr) — another crate's source compiled into this one.
_PATH_ATTR_RE = re.compile(r"#\s*\[\s*(?:cfg_attr\s*\([^\]\"]*(?:\"[^\"]*\"[^\]\"]*)*?)?\bpath\s*=\s*r?#*\"([^\"]+)\"")
# env!("CARGO_MANIFEST_DIR") — target segments follow, relative to the CRATE dir.
_MANIFEST_RE = re.compile(r"env!\(\s*\"CARGO_MANIFEST_DIR\"\s*\)")
_STR_RE = re.compile(r"\"([^\"\n]+)\"")
# Climbing from the crate dir: `.parent()`, `.ancestors().nth(N)` or a bare "../..".
_CLIMB_RE = re.compile(r"\.parent\(\)|\.ancestors\(\)\s*\.nth\(\s*(\d+)\s*\)|\"/?((?:\.\./)*\.\.)/?\"")
# What a literal may put before its `../`: a format placeholder for the base, a slash, or both.
_BASE_PREFIX_RE = re.compile(r"^(?:\{[^}]*\})?/?(?=\.\./)")
_COMMENT_LINE_RE = re.compile(r"^\s*//.*$", re.MULTILINE)
# A `.join(` whose next non-space char is not a quote == a runtime (non-literal)
# path segment: the statically-resolved path is only a PREFIX of the real read.
_DYNAMIC_JOIN_RE = re.compile(r"\.join\(\s*[^\"\s)]")


@dataclass
class Ref:
    """One out-of-crate input reference discovered in a crate's sources."""

    crate: str  # the reading crate (workspace-member name)
    src: str  # repo-relative source file the reference lives in
    resolved: str  # repo-relative POSIX target ('.' == the workspace root)
    kind: str  # "include"|"path_attr"|"manifest_join"|"named_path"|"root_literal"
    dynamic: bool  # True => `resolved` is a prefix (a non-literal join followed)


@dataclass(frozen=True)
class Residual:
    """A KNOWN out-of-crate read the ownership map CANNOT cover.

    These are sibling-crate reads where the reader is not in the owner's
    reverse-dependency closure (so no `[[map]]` entry can attribute them — the
    selector resolves an in-crate path by prefix-ownership before it ever
    consults the map), or a statically-unresolvable runtime path. Each is
    backstopped by the nightly FULL run (design §6.1) and carries a fix bead.
    A residual that matches NO discovered read is flagged STALE (keeps this list
    honest); a NEW uncovered read that is not listed here FAILS the audit.
    """

    crate: str
    target: str  # repo-relative prefix ('.' matches the workspace-root dynamic read)
    reason: str


# --- acknowledged residuals (audit-proven; each has a fix bead) --------------
# EMPTY — every out-of-crate input in the workspace is now COVERED (a full-run
# trigger, an ownership-map attribution, a reverse-dependency closure, or an
# additional-readers union). Keep it that way: a NEW uncovered read must be fixed
# or attributed, not acknowledged, unless neither is genuinely available. If you do
# add an entry, give it a justification AND a fix bead — and note that a residual
# matching no discovered read is reported STALE, so a fixed one cannot linger.
#
# History (both closed by input-relocation-shaped fixes, not by weakening a gate):
# * sq-m4bxc closed the two sibling-crate include residuals (sparq-zk ->
#   secprop-ext.ttl, sparq-reason -> sparq-solid/rules) with the ci_select
#   additional-readers mechanism (a `readers` entry in ci/path-ownership.toml
#   unions the extra reader into the affected set — monotone, fail-safe). They are
#   now COVERED "additional-readers map".
# * sq-z1xv8 closed residual 3: sparq-conformance's
#   tests/scoreboard_floors.rs read SIBLING-CRATE TEST SOURCES at a
#   runtime-computed workspace path (statically unresolvable, so it collapsed to
#   '.' and no `readers` entry could attribute it). The eleven affected floors moved
#   into the zero-dependency `sparq-conformance-floors` crate, imported by BOTH the
#   enforcing runner and sparq-conformance's scoreboard registry, so the guard reads
#   no foreign source at all and the cargo edges put every enforcing crate in the
#   floors crate's reverse-dependency closure. The surviving textual reads are
#   crate-local (rooted at CARGO_MANIFEST_DIR), pinned by that guard's
#   `textual_guard_reads_only_crate_local_sources` test.
KNOWN_RESIDUALS: tuple[Residual, ...] = ()

# --- roots a full-run trigger no longer proves -------------------------------
# The required check's own selector (scripts/ci_fast_scope.py) treats a path under these
# roots as having no Rust effect, because that check runs no cargo-deny and no cargo-vet
# and reads only the handful of workflow, action and script paths its own table names. So "it is a §4.1 full-run
# trigger" has stopped being a PROOF that a crate read of such a path is covered:
# the trigger still forces the full matrix in ci_select (every other workflow), but
# ci-fast would skip the reading crate's tests. A read under these roots must
# therefore be ATTRIBUTED in ci/path-ownership.toml like any other out-of-crate
# input, which is what ci_fast_scope then reads to keep the path out of its inert
# set. Everything else in the trigger table (Cargo.lock, Cargo.toml,
# rust-toolchain*, .cargo/, ci/path-ownership.toml) is still a proof: those are on
# ci_fast_scope's own everything table too, or it compares them itself (Cargo.lock).
_TRIGGER_IS_NOT_A_PROOF: tuple[str, ...] = ("deny.toml", "supply-chain/", ".github/", "scripts/")


def _trigger_proves_coverage(path: str) -> bool:
    for root in _TRIGGER_IS_NOT_A_PROOF:
        if path == root.rstrip("/") or (root.endswith("/") and path.startswith(root)):
            return False
    return True


# --- discovery ---------------------------------------------------------------
def enumerate_crates(repo_root: str) -> dict[str, str]:
    """Map crates/<dir> (repo-relative) -> crate NAME parsed from its Cargo.toml.

    Name is read from the manifest (not assumed == dir) so the audit stays
    correct if a crate's package name ever diverges from its directory.
    """
    crates_dir = os.path.join(repo_root, "crates")
    out: dict[str, str] = {}
    if not os.path.isdir(crates_dir):
        return out
    for entry in sorted(os.listdir(crates_dir)):
        manifest = os.path.join(crates_dir, entry, "Cargo.toml")
        if not os.path.isfile(manifest):
            continue
        name = entry
        with open(manifest, encoding="utf-8") as fh:
            for line in fh:
                m = re.match(r"\s*name\s*=\s*\"([^\"]+)\"", line)
                if m:
                    name = m.group(1)
                    break
        out[f"crates/{entry}"] = name
    return out


def fetched_roots(repo_root: str) -> set[str]:
    """Roots that a clean clone does NOT have on disk but a fetch script creates.

    Used by the map-validity check (#1392 refinement): a `tests/w3c/**` or
    `tests/odrl-test-suite/**` pattern must not falsely fail "pattern root does
    not exist" on a clean clone. The allowlist is DERIVED from the destination
    dir literals in scripts/fetch-*.sh (self-maintaining — a new fetched suite
    is picked up automatically), not hard-coded.
    """
    roots: set[str] = set()
    scripts_dir = os.path.join(repo_root, "scripts")
    if not os.path.isdir(scripts_dir):
        return roots
    dest_re = re.compile(r"(?:tests|bench)/[A-Za-z0-9._-]+(?:/[A-Za-z0-9._-]+)*")
    for fn in sorted(os.listdir(scripts_dir)):
        if not (fn.startswith("fetch-") and fn.endswith(".sh")):
            continue
        try:
            with open(os.path.join(scripts_dir, fn), encoding="utf-8", errors="replace") as fh:
                text = fh.read()
        except OSError:
            continue
        for m in dest_re.finditer(text):
            parts = m.group(0).split("/")
            roots.add("/".join(parts[:2]))
    return roots


def _walk_rs(base: str) -> list[str]:
    """Every `.rs` file under `base`, THROUGH directory symlinks (m5).

    A fixture or module directory that is a symlink is still a directory this crate
    compiles from, and `os.walk` leaves those unopened by default — so their reads would
    never be audited. A realpath set stops a link that points back at an ancestor.
    """
    out: list[str] = []
    seen: set[str] = set()
    for dirpath, dirs, names in os.walk(base, followlinks=True):
        real = os.path.realpath(dirpath)
        if real in seen:
            dirs[:] = []
            continue
        seen.add(real)
        out += [os.path.join(dirpath, n) for n in names if n.endswith(".rs")]
    return out


def _crate_source_files(repo_root: str, crate_reldir: str) -> list[str]:
    base = os.path.join(repo_root, crate_reldir)
    files: list[str] = []
    for sub in _SCAN_SUBDIRS:
        files += _walk_rs(os.path.join(base, sub))
    for extra in _SCAN_FILES + _manifest_build_files(base):
        p = os.path.join(base, extra)
        if os.path.isfile(p):
            files.append(p)
    return files


def _manifest_build_files(crate_dir_abs: str) -> tuple[str, ...]:
    """The build script a manifest names with `build = "..."`, and its directory.

    `build.rs` is only the DEFAULT name. A crate whose manifest says
    `build = "build/main.rs"` has a build script the `build.rs` entry of _SCAN_FILES
    never opens — and a build script's reads are test inputs like any other. When the
    named script sits in a directory of its own, every `.rs` beside it is scanned too,
    since a build script splits into modules like anything else.
    """
    manifest = os.path.join(crate_dir_abs, "Cargo.toml")
    try:
        with open(manifest, encoding="utf-8") as fh:
            text = fh.read()
    except OSError:
        return ()
    match = re.search(r"(?m)^\s*build\s*=\s*\"([^\"]+)\"", text)
    if not match:
        return ()
    named = match.group(1)
    out = [named]
    parent = os.path.dirname(named)
    if parent:
        out += [os.path.relpath(f, crate_dir_abs)
                for f in _walk_rs(os.path.join(crate_dir_abs, parent))]
    return tuple(dict.fromkeys(out))


def _rel(repo_root: str, abspath: str) -> str:
    return PurePosixPath(os.path.relpath(abspath, repo_root)).as_posix()


def _path_attr_target(src_dir: str, target: str) -> str:
    """The file a `#[path]` attribute names.

    Inside inline modules the path starts one directory deeper per module, so try those
    depths too. The directory names do not matter: only a target that climbs back out of
    them can leave the crate.
    """
    bases = [os.path.join(src_dir, *["_"] * depth) for depth in range(4)]
    candidates = [os.path.normpath(os.path.join(base, target)) for base in bases]
    return next((c for c in candidates if os.path.isfile(c)), candidates[0])


def _named_paths(text: str, crate_dir: str, src_dir: str) -> set[str]:
    """Existing paths that string literals name by climbing out with `..`, or from a
    directory above the crate that the file climbed to.

    This does not follow variables. It resolves each literal from every directory it could
    start from: the crate directory (also a test's working directory) and the source
    file's. A path that resolves nowhere is not a read of a committed file, and neither is
    the crate's directory or one above it (often a dot-segment IRI such as "a/../..").
    Include and `#[path]` targets are left out: they resolve from the source file alone.
    """
    text = _PATH_ATTR_RE.sub("", _INCLUDE_RE.sub("", _COMMENT_LINE_RE.sub("", text)))
    literals = {_BASE_PREFIX_RE.sub("", seg).split("{", 1)[0].rstrip() for seg in _STR_RE.findall(text)}
    named = [seg for seg in literals if _pathlike(seg) and seg.strip("./")]  # not a bare "../.."
    found: set[str] = set()
    for seg in named:
        if "../" in seg:
            found |= {os.path.normpath(os.path.join(base, seg)) for base in (crate_dir, src_dir)}
    for m in re.finditer(r"\"CARGO_MANIFEST_DIR\"", text):
        climbs = _CLIMB_RE.finditer(text[m.end():m.end() + 240].split(";", 1)[0])
        climbed = sum(c.group(2).count("..") if c.group(2) else int(c.group(1) or 1) for c in climbs)
        if climbed:
            base = os.path.join(crate_dir, *[".."] * climbed)
            found |= {os.path.normpath(os.path.join(base, seg)) for seg in named if "../" not in seg}
    return {p for p in found if os.path.exists(p) and not (crate_dir + os.sep).startswith(p + os.sep)}


# The four roots a full-run TRIGGER does not prove coverage for (_TRIGGER_IS_NOT_A_PROOF,
# above): the required check may treat a diff confined to them as having no Rust effect, so
# a crate that READS one of them must be attributed in ci/path-ownership.toml. The scan for
# those four is therefore deliberately the widest one here. _named_paths only resolves a
# literal that climbs with `..`, has no spaces, and is a path on its own — so it does not
# see `root().join("scripts")`, `current_dir("../..")` or a shell line like
# `bash -c "cd ../.. && ./scripts/x.sh"`. This one looks INSIDE every non-comment literal,
# spaces and all, and treats a bare `"scripts"`/`".github"`/`"supply-chain"` join segment as
# a read of that root. It is a widening, not a proof of completeness: a path assembled from
# variables or `concat!` is still invisible to any text scan, which is why the ownership map
# is the authority and this is the net under it.
_ROOT_PATH_RE = re.compile(
    r"(?<![A-Za-z0-9_./-])(?:\.{1,2}/)*"
    r"((?:\.github|scripts|supply-chain)/[A-Za-z0-9_./-]+|deny\.toml)")
_ROOT_SEGMENTS = (".github", "scripts", "supply-chain")
# Any double-quoted literal, escapes included — _STR_RE stops at a space, this must not.
_STR_ANY_RE = re.compile(r"\"((?:[^\"\\\n]|\\.)*)\"")
# A format placeholder, and the separator after it: `{base}/scripts/x` names scripts/x.
_PLACEHOLDER_RE = re.compile(r"\{[^}\n]*\}/?")


def _root_literals(text: str, repo_root: str) -> set[str]:
    """Existing paths under the four roots that any string literal in `text` names."""
    found: set[str] = set()
    for literal in _STR_ANY_RE.findall(_COMMENT_LINE_RE.sub("", text)):
        if literal in _ROOT_SEGMENTS:
            found.add(os.path.join(repo_root, literal))
            continue
        for match in _ROOT_PATH_RE.finditer(_PLACEHOLDER_RE.sub(" ", literal)):
            found.add(os.path.join(repo_root, match.group(1)))
    return {p for p in found if os.path.exists(p)}


def _pathlike(seg: str) -> bool:
    seg = seg.strip()
    if not seg or " " in seg:
        return False
    return "/" in seg or seg.startswith("..") or re.search(r"\.[A-Za-z0-9]{1,6}$", seg) is not None


def scan_refs(repo_root: str, crate_roots: dict[str, str]) -> list[Ref]:
    """Discover every out-of-crate input reference in every crate.

    Returns only references that ESCAPE the reading crate's own directory
    (in-crate `../README.md`-style includes are not test-selection inputs).
    Deduplicated per (crate, resolved).
    """
    refs: list[Ref] = []
    seen: set[tuple[str, str]] = set()

    real_root = os.path.realpath(repo_root)

    def add(crate: str, src_abs: str, resolved_abs: str, kind: str, dynamic: bool) -> None:
        # THROUGH SYMLINKS (m5): a path that is inside the crate only by name but
        # resolves elsewhere in the repo is an out-of-crate read like any other, and the
        # place a diff would name it is where it really is.
        resolved = _rel(real_root, os.path.realpath(resolved_abs))
        crate_dir = None
        for reldir, name in crate_roots.items():
            if name == crate:
                crate_dir = reldir
                break
        # Skip references that stay inside the reading crate's own dir.
        if crate_dir is not None and (resolved == crate_dir or resolved.startswith(crate_dir + "/")):
            return
        key = (crate, resolved)
        if key in seen:
            return
        seen.add(key)
        refs.append(Ref(crate=crate, src=_rel(repo_root, src_abs), resolved=resolved, kind=kind, dynamic=dynamic))

    for crate_reldir, crate_name in crate_roots.items():
        crate_dir_abs = os.path.join(repo_root, crate_reldir)
        for src_abs in _crate_source_files(repo_root, crate_reldir):
            # A source file that is inside the crate only by name — a symlink, or a file
            # under a symlinked directory — is compiled from wherever it really is, and
            # that is the path a diff names (m5). `add` drops it if it stays in the crate.
            if os.path.realpath(src_abs) != os.path.abspath(src_abs):
                add(crate_name, src_abs, src_abs, "symlink", dynamic=False)
            try:
                with open(src_abs, encoding="utf-8", errors="replace") as fh:
                    text = fh.read()
            except OSError:
                continue
            src_dir = os.path.dirname(src_abs)
            for m in _INCLUDE_RE.finditer(text):
                resolved_abs = os.path.normpath(os.path.join(src_dir, m.group(1)))
                add(crate_name, src_abs, resolved_abs, "include", dynamic=False)
            for m in _PATH_ATTR_RE.finditer(text):
                add(crate_name, src_abs, _path_attr_target(src_dir, m.group(1)), "path_attr", dynamic=False)
            if _rel(crate_dir_abs, src_abs).startswith("examples/"):
                continue
            for m in _MANIFEST_RE.finditer(text):
                window = text[m.end():m.end() + 240]
                window = window.split(";", 1)[0]
                segs = [s for s in _STR_RE.findall(window) if _pathlike(s)]
                if not segs:
                    continue
                joined = crate_dir_abs
                for seg in segs:
                    joined = os.path.join(joined, seg.lstrip("/"))
                resolved_abs = os.path.normpath(joined)
                dynamic = bool(_DYNAMIC_JOIN_RE.search(window))
                add(crate_name, src_abs, resolved_abs, "manifest_join", dynamic)
            for path in sorted(_named_paths(text, crate_dir_abs, src_dir)):
                if not _rel(repo_root, path).startswith("../"):  # not a file of this repository
                    add(crate_name, src_abs, path, "named_path", dynamic=False)
            for path in sorted(_root_literals(text, repo_root)):
                add(crate_name, src_abs, path, "root_literal", dynamic=False)
    return refs


# --- coverage classification -------------------------------------------------
@dataclass
class AuditResult:
    ok: bool
    findings: list[str] = field(default_factory=list)
    covered: list[tuple[str, str, str]] = field(default_factory=list)  # (crate, resolved, how)
    acknowledged: list[tuple[str, str]] = field(default_factory=list)  # (crate, resolved)


def _ack_for(ref: Ref, acks: tuple[Residual, ...]) -> Residual | None:
    for r in acks:
        if r.crate != ref.crate:
            continue
        if r.target == ".":
            if ref.resolved == ".":
                return r
        elif ref.resolved == r.target or ref.resolved.startswith(r.target + "/"):
            return r
    return None


def audit_refs(
    refs: list[Ref],
    crate_roots: dict[str, str],
    map_entries: list[dict],
    closures: dict[str, set[str]],
    acks: tuple[Residual, ...] = KNOWN_RESIDUALS,
) -> AuditResult:
    """Pure core: classify each discovered ref; findings => not ok.

    `closures[D]` is D's reverse-dependency closure (from ci_select); a missing
    key defaults to {D} (conservative: only D itself covers a D-owned path).
    """
    owners = sorted(((d, n) for d, n in crate_roots.items()), key=lambda p: len(p[0]), reverse=True)
    res = AuditResult(ok=True)
    used_acks: set[Residual] = set()

    for ref in refs:
        owner = cs.owning_package(ref.resolved, owners) if ref.resolved != "." else None

        if owner == ref.crate:
            res.covered.append((ref.crate, ref.resolved, "in-crate"))
            continue

        if owner is None:
            # Repo-level input: trigger, then map, then ack, then FAIL.
            trig = cs._trigger_match(ref.resolved)
            if trig is not None and _trigger_proves_coverage(ref.resolved):
                res.covered.append((ref.crate, ref.resolved, "full-run trigger"))
                continue
            verdict = None
            try:
                verdict = cs.apply_ownership_map(ref.resolved, map_entries)
            except cs.SelectorError as exc:  # malformed entry => surface as a finding
                res.findings.append(f"{ref.crate}: malformed map entry for {ref.resolved}: {exc}")
                continue
            if verdict is not None:
                kind, crates = verdict
                if kind == "safe":
                    res.findings.append(
                        f"{ref.crate} reads {ref.resolved} (from {ref.src}) but it is SAFE-listed "
                        f"(proven-inert) — a SAFE path must not be read by any crate; remove the "
                        f"safe entry or attribute the path"
                    )
                    continue
                if ref.crate in crates:
                    res.covered.append((ref.crate, ref.resolved, "ownership map"))
                    continue
                # Mapped, but this reader is not listed -> silent unsound skip.
                ack = _ack_for(ref, acks)
                if ack is not None:
                    used_acks.add(ack)
                    res.acknowledged.append((ref.crate, ref.resolved))
                    continue
                res.findings.append(
                    f"{ref.crate} reads {ref.resolved} (from {ref.src}) which is mapped to "
                    f"{crates} but NOT to {ref.crate!r}; add it to that entry's `crates`"
                )
                continue
            # Unmapped repo-level input.
            ack = _ack_for(ref, acks)
            if ack is not None:
                used_acks.add(ack)
                res.acknowledged.append((ref.crate, ref.resolved))
                continue
            res.findings.append(
                f"{ref.crate} reads UNMAPPED repo-level input {ref.resolved} (from {ref.src}); "
                f"add a ci/path-ownership.toml [[map]] entry attributing it to {ref.crate!r}"
            )
            continue

        # owner is a different crate D: covered iff reader in reverse-closure(D),
        # OR the ownership map declares this reader an additional-reader for the
        # path (sq-m4bxc — the selector unions it into the affected set even
        # though D owns the path; the dep edge that reverse-closure would need is
        # a forbidden cycle).
        if ref.crate in closures.get(owner, {owner}):
            res.covered.append((ref.crate, ref.resolved, f"dep-closure of {owner}"))
            continue
        if ref.crate in cs.additional_readers(ref.resolved, map_entries):
            res.covered.append((ref.crate, ref.resolved, "additional-readers map"))
            continue
        ack = _ack_for(ref, acks)
        if ack is not None:
            used_acks.add(ack)
            res.acknowledged.append((ref.crate, ref.resolved))
            continue
        res.findings.append(
            f"{ref.crate} reads {ref.resolved} owned by {owner!r} (from {ref.src}) but is NOT in "
            f"{owner}'s reverse-dependency closure; a change to {owner}'s dir would skip {ref.crate}. "
            f"Add a dep edge, relocate the input, or acknowledge it as a residual"
        )

    for r in acks:
        if r not in used_acks:
            res.findings.append(
                f"STALE acknowledged residual: {r.crate} -> {r.target} matched no discovered read; "
                f"remove it from KNOWN_RESIDUALS"
            )

    res.ok = not res.findings
    return res


# --- real-workspace entrypoint ----------------------------------------------
def _closures_from_meta(meta: dict) -> dict[str, set[str]]:
    ws = cs.parse_workspace(meta)
    return {name: cs.reverse_closure(name, ws.reverse_adj) for name in ws.members}


def run_audit(repo_root: str, map_file: str | None, meta: dict) -> AuditResult:
    crate_roots = enumerate_crates(repo_root)
    map_entries = cs.load_ownership_map(map_file)
    closures = _closures_from_meta(meta)
    refs = scan_refs(repo_root, crate_roots)
    return audit_refs(refs, crate_roots, map_entries, closures)


def map_problems(repo_root: str, map_file: str) -> list[str]:
    """Every entry of the ownership map that names a crate or a path the tree lacks."""
    with open(os.path.join(repo_root, "Cargo.toml"), "rb") as fh:
        listed = set(workspace_members(Path(repo_root), tomllib.load(fh)["workspace"]))
    members = {name for folder, name in enumerate_crates(repo_root).items() if folder in listed}
    return cs.validate_map(cs.load_ownership_map(map_file), members,
                           known_generated_roots=fetched_roots(repo_root), repo_root=repo_root)


def _parse_args(argv: list[str] | None) -> argparse.Namespace:
    p = argparse.ArgumentParser(description="Out-of-crate-input audit (design §4.2).")
    p.add_argument("--repo-root", help="repo root (default: git toplevel)")
    p.add_argument("--map", dest="map_file", help="ownership map (default ci/path-ownership.toml)")
    p.add_argument("--map-only", action="store_true",
                   help="only check that the crates and paths the map names exist (no cargo)")
    p.add_argument("--metadata-file", help="cargo metadata JSON snapshot (default: run cargo)")
    return p.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = _parse_args(argv)
    repo_root = args.repo_root or cs._resolve_repo_root(None) or os.getcwd()
    map_file = args.map_file or os.path.join(repo_root, "ci", "path-ownership.toml")
    if args.map_only:
        problems = map_problems(repo_root, map_file)
        print(f"ownership map: {len(problems)} problem(s)")
        for problem in problems:
            print(f"  - {problem}")
        return 1 if problems else 0
    try:
        meta = cs.load_metadata(args.metadata_file, repo_root)
    except Exception as exc:  # noqa: BLE001 - report cleanly, do not traceback
        print(f"out-of-crate-input audit: could not load cargo metadata: {exc}", file=sys.stderr)
        return 2
    result = run_audit(repo_root, map_file if os.path.exists(map_file) else None, meta)
    print(f"out-of-crate-input audit: {len(result.covered)} covered, "
          f"{len(result.acknowledged)} acknowledged residual(s), {len(result.findings)} finding(s)")
    for c, r, how in sorted(result.covered):
        print(f"  ok   {c} -> {r}  [{how}]")
    for c, r in sorted(result.acknowledged):
        print(f"  ack  {c} -> {r}")
    for f in result.findings:
        print(f"  FAIL {f}")
    if not result.covered:
        print("  FAIL no read of a file outside its crate was found: the scan is blind")
        return 1
    return 0 if result.ok else 1


if __name__ == "__main__":
    sys.exit(main())
