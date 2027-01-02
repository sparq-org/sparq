#!/usr/bin/env python3
# Hermetic unit tests for the ci/path-ownership.toml map + the
# out-of-crate-input audit (bead sq-fmx4u.2, epic sq-fmx4u).
#
# Covers the design §4 acceptance criteria:
#   * map-validity: a `crates` name that is no live member and a pattern root that
#     neither exists nor is a FETCHED/GENERATED suite (allowlist, #1392 — not brittle
#     on a clean clone) are reported;
#   * the [triggers] mirror stays == ci_select._FULL_TRIGGERS (drift guard);
#   * one test per §4.1 trigger class => mode=full (the map cannot shadow a
#     trigger);
#   * the map never WEAKENS the fail-closed set (no safe/attribution entry
#     matches a trigger path);
#   * NEGATIVE: an AGENTS.md / skills/** change SELECTS sparq-kb (not skipped);
#   * the audit itself: mapped/unmapped/cross-crate/acknowledged/safe-read/stale
#     classification. The audit of the REAL workspace is a step of ci-fast.yml and
#     ci-main.yml.
#
# Disjoint from bead .1's files: this module imports ci_select.py + the sibling
# ci_audit_inputs.py; it edits neither.
#
# Run:  python3 scripts/tests/test_path_ownership.py   (stdlib only; no pytest)

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
SCRIPTS = REPO_ROOT / "scripts"
MAP_FILE = REPO_ROOT / "ci" / "path-ownership.toml"


def _load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


cs = _load("ci_select", SCRIPTS / "ci_select.py")
audit = _load("ci_audit_inputs", SCRIPTS / "ci_audit_inputs.py")


# --- shared synthetic metadata ----------------------------------------------
def _dep(name):
    return {"name": name, "kind": None, "optional": False, "target": None, "path": None}


def _pkg(name, deps=()):
    return {
        "id": f"path+file:///repo/crates/{name}#0.1.0",
        "name": name,
        "source": None,
        "manifest_path": f"/repo/crates/{name}/Cargo.toml",
        "dependencies": [_dep(d) for d in deps],
    }


# A synthetic workspace whose members are exactly the crate names the REAL map
# references (so cs.select accepts the map), plus a leaf `sparq-leaf`. sparq-kb
# is a leaf here (no in-repo dependents) so an AGENTS.md change selects exactly
# {sparq-kb}.
_MAP_CRATES = [
    "sparq-kb", "sparq-conformance", "sparq-policy", "sparq-engine",
    "sparq-introspect", "sparq-nlq", "sparq-sim", "sparq-vectors", "sparq-zk-compose",
]


def _map_meta():
    pkgs = [_pkg(n) for n in _MAP_CRATES] + [_pkg("sparq-leaf", deps=["sparq-engine"])]
    return {
        "workspace_root": "/repo",
        "packages": pkgs,
        "workspace_members": [p["id"] for p in pkgs],
    }


def _real_map_entries():
    return cs.load_ownership_map(str(MAP_FILE))


def _raw_toml():
    with open(MAP_FILE, "rb") as fh:
        return tomllib.load(fh)


# §4.1 trigger rows — one representative changed path per class.
_TRIGGER_PATHS = {
    "Cargo.lock": "Cargo.lock",
    "root Cargo.toml": "Cargo.toml",
    "rust-toolchain": "rust-toolchain",
    "rust-toolchain.toml": "rust-toolchain.toml",
    ".cargo/**": ".cargo/config.toml",
    ".github/**": ".github/workflows/ci.yml",
    "scripts/**": "scripts/ci_select.py",
    "deny.toml": "deny.toml",
    "supply-chain/**": "supply-chain/audits.toml",
    "ci/path-ownership.toml": "ci/path-ownership.toml",
}


class MapValidityTests(unittest.TestCase):
    """Every crate the map names is a member; every pattern root exists or is fetched.

    `ci_audit_inputs.py --map-only` holds the shipped map to that, in ci-fast. This holds it to
    finding each way to be wrong.
    """

    def _problems(self, map_text, members=("a",)):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in ("a", "gone-from-the-workspace"):
                (root / "crates" / name).mkdir(parents=True)
                (root / "crates" / name / "Cargo.toml").write_text(f'[package]\nname = "sparq-{name}"\n')
            (root / "Cargo.toml").write_text(
                f"[workspace]\nmembers = {json.dumps([f'crates/{m}' for m in members])}\n")
            (root / "scripts").mkdir()
            (root / "scripts/fetch-suite.sh").write_text("dest=tests/fetched\n")
            (root / "ci").mkdir()
            (root / "ci/path-ownership.toml").write_text(map_text)
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = audit.main(["--repo-root", tmp, "--map-only"])
            faults = [line for line in out.getvalue().splitlines() if line.startswith("  - ")]
            self.assertEqual(code, 1 if faults else 0, out.getvalue())
            return faults

    def test_a_map_that_names_what_is_there_is_valid(self):
        self.assertEqual(self._problems(
            '[[map]]\npattern = "crates/a/**"\nreaders = ["sparq-a"]\n'
            '[[map]]\npattern = "tests/fetched/**"\ncrates = ["sparq-a"]\n'), [])

    def test_each_name_that_is_not_there_is_reported(self):
        for entry, expected in (
                ('pattern = "docs/gone/**"\nsafe = true', "'docs/gone' does not exist"),
                ('pattern = "ci/**"\ncrates = ["sparq-b"]', "unknown crate 'sparq-b'"),
                ('pattern = "ci/**"\nreaders = ["sparq-b"]', "unknown readers crate 'sparq-b'"),
                ('pattern = "ci/**"\ncrates = ["sparq-gone-from-the-workspace"]', "unknown crate")):
            with self.subTest(entry):
                [fault] = self._problems(f"[[map]]\n{entry}\n")
                self.assertIn(expected, fault)

    def test_fetched_allowlist_covers_missing_roots(self):
        # The two fetched suites the map references must be in the allowlist so
        # they do not falsely fail on a clean clone (design §4.2 / #1392).
        allow = audit.fetched_roots(str(REPO_ROOT))
        self.assertIn("tests/w3c", allow)
        self.assertIn("tests/odrl-test-suite", allow)

    def test_query_catalogue_change_is_attributed_to_every_reader(self):
        entries = _real_map_entries()
        kind, owners = cs.apply_ownership_map(
            "js/zk-query/assets/catalogue.json", entries
        )
        self.assertEqual(kind, "crates")
        self.assertCountEqual(owners, ["sparq-zk-query", "sparq-zk-query-wasm", "sparq-zk-acir"])
        self.assertEqual(
            cs.apply_ownership_map("js/zk-query/index.js", entries),
            ("crates", ["sparq-zk-query-wasm"]),
        )


class TriggerMirrorTests(unittest.TestCase):
    """The informational [triggers] table must not drift from _FULL_TRIGGERS."""

    def test_triggers_mirror_matches_selector(self):
        declared = _raw_toml()["triggers"]["patterns"]
        builtin = [pat for pat, _reason in cs._FULL_TRIGGERS]
        self.assertEqual(declared, builtin,
                         "ci/path-ownership.toml [triggers] drifted from ci_select._FULL_TRIGGERS")

    def test_wasm_lane_mirrors_selector(self):
        self.assertCountEqual(_raw_toml()["lanes"]["wasm"], cs._LANE_SEEDS["wasm"])


class TriggerClassTests(unittest.TestCase):
    """One test per §4.1 row: a change there forces mode=full, map notwithstanding."""

    def setUp(self):
        self.meta = _map_meta()
        self.map = _real_map_entries()

    def test_each_trigger_class_forces_full(self):
        for label, path in _TRIGGER_PATHS.items():
            with self.subTest(trigger=label):
                # Pair the trigger with an ordinary crate change to prove the
                # trigger dominates rather than the crate narrowing the run.
                sel = cs.select([path, "crates/sparq-kb/src/lib.rs"], self.meta, self.map)
                self.assertEqual(sel.mode, "full", f"{label} ({path}) should force full")


class MapNeverWeakensTests(unittest.TestCase):
    """No map entry may match a trigger path (it can only EXTEND the fail set)."""

    def test_no_map_entry_shadows_a_trigger(self):
        entries = _real_map_entries()
        for label, path in _TRIGGER_PATHS.items():
            with self.subTest(trigger=label):
                verdict = cs.apply_ownership_map(path, entries)
                self.assertIsNone(
                    verdict,
                    f"map entry matches trigger path {path!r} ({verdict}); it must not — "
                    f"triggers are the fail-closed backbone",
                )


class NegativeKbSelectionTests(unittest.TestCase):
    """AGENTS.md / skills/** changes SELECT sparq-kb — they are never skipped."""

    def setUp(self):
        self.meta = _map_meta()
        self.map = _real_map_entries()

    def test_agents_md_change_selects_kb(self):
        sel = cs.select(["AGENTS.md"], self.meta, self.map)
        self.assertEqual(sel.mode, "selected")
        self.assertIn("sparq-kb", sel.affected)

    def test_contributor_guides_keep_the_charter_owner(self):
        guide = "docs/contributing/checks.md"
        self.assertEqual(cs.select([guide], self.meta, self.map).affected, ["sparq-kb"])
        for entries in (None, self.map):
            self.assertEqual(cs.classify_change([guide], entries), cs.classify_change(["AGENTS.md"], entries))
        self.assertEqual(cs.select(["docs/branch-protection.md"], self.meta, self.map).affected, [])

    def test_skill_change_selects_kb(self):
        sel = cs.select(["skills/query-pkg/SKILL.md"], self.meta, self.map)
        self.assertEqual(sel.mode, "selected")
        self.assertIn("sparq-kb", sel.affected)

    def test_kb_is_not_silently_skipped(self):
        # The failure mode the negative test guards against: a SAFE-list mistake
        # would make the change select the EMPTY set (kb skipped). Prove not.
        sel = cs.select(["AGENTS.md"], self.meta, self.map)
        self.assertNotEqual(sel.affected, [], "AGENTS.md must not resolve to an empty (all-skipped) set")

    def test_research_change_is_safe_and_skips_all(self):
        # Contrast: a proven-inert SAFE path selects nobody (design intent).
        sel = cs.select(["research/change-based-test-selection.md"], self.meta, self.map)
        self.assertEqual(sel.mode, "selected")
        self.assertEqual(sel.affected, [])


# --- audit fixtures ---------------------------------------------------------
_CRATE_ROOTS = {
    "crates/a": "crate-a",
    "crates/b": "crate-b",
    "crates/c": "crate-c",
}
# reverse closures: crate-b depends on crate-c (so c-change runs b).
_CLOSURES = {"crate-a": {"crate-a"}, "crate-b": {"crate-b"}, "crate-c": {"crate-c", "crate-b"}}


def _ref(crate, resolved, kind="manifest_join", src="crates/x/tests/t.rs", dynamic=False):
    return audit.Ref(crate=crate, src=src, resolved=resolved, kind=kind, dynamic=dynamic)


class AuditUnitTests(unittest.TestCase):
    """Hermetic classification tests — no cargo, no real tree."""

    def _audit(self, refs, entries, acks=()):
        return audit.audit_refs(refs, _CRATE_ROOTS, entries, _CLOSURES, acks=acks)

    def test_mapped_repo_level_input_is_covered(self):
        entries = [{"pattern": "data/**", "crates": ["crate-a"]}]
        r = self._audit([_ref("crate-a", "data/x.ttl")], entries)
        self.assertTrue(r.ok, r.findings)

    def test_unmapped_repo_level_input_is_a_finding(self):
        r = self._audit([_ref("crate-a", "data/x.ttl")], [])
        self.assertFalse(r.ok)
        self.assertTrue(any("UNMAPPED" in f for f in r.findings))

    def test_trigger_path_is_covered(self):
        r = self._audit([_ref("crate-a", "Cargo.lock")], [])
        self.assertTrue(r.ok, r.findings)

    def test_a_trigger_the_required_check_may_narrow_is_not_a_proof(self):
        """`.github/**`, `scripts/**`, `deny.toml` and `supply-chain/**` force the full
        matrix here but may count as having no Rust effect for the one required check
        (scripts/ci_fast_scope.py), so a crate read of one must be ATTRIBUTED — that
        attribution is also what keeps the path out of that check's inert set."""
        for path in ("scripts/gen.sh", ".github/workflows/x.yml", "deny.toml",
                     "supply-chain/audits.toml"):
            with self.subTest(path):
                r = self._audit([_ref("crate-a", path)], [])
                self.assertFalse(r.ok)
                self.assertTrue(any("UNMAPPED" in f for f in r.findings), r.findings)
                attributed = [{"pattern": path, "crates": ["crate-a"]}]
                self.assertTrue(self._audit([_ref("crate-a", path)], attributed).ok)

    def test_cross_crate_read_in_closure_is_covered(self):
        # crate-b reads a file inside crate-c; b in closure(c) -> covered.
        r = self._audit([_ref("crate-b", "crates/c/data/x")], [])
        self.assertTrue(r.ok, r.findings)

    def test_cross_crate_read_not_in_closure_is_a_finding(self):
        # crate-a reads a file inside crate-c; a NOT in closure(c) -> finding.
        r = self._audit([_ref("crate-a", "crates/c/data/x")], [])
        self.assertFalse(r.ok)
        self.assertTrue(any("reverse-dependency closure" in f for f in r.findings))

    def test_acknowledged_residual_passes(self):
        acks = (audit.Residual("crate-a", "crates/c/data", "known; backstopped"),)
        r = self._audit([_ref("crate-a", "crates/c/data/x")], [], acks=acks)
        self.assertTrue(r.ok, r.findings)
        self.assertEqual(r.acknowledged, [("crate-a", "crates/c/data/x")])

    def test_shipped_residual_list_is_empty(self):
        # sq-z1xv8 — residual 3 (sparq-conformance's scoreboard_floors.rs
        # reading sibling test sources at a runtime-built workspace path) was the last
        # acknowledged residual; the shared sparq-conformance-floors crate relocated the
        # input so the read is gone. Nothing is acknowledged any more, and this pins that
        # posture: a NEW out-of-crate read must be fixed or attributed in
        # ci/path-ownership.toml, not parked on the nightly full-run backstop. Removing
        # this assertion is the deliberate act of re-opening that door.
        self.assertEqual(
            audit.KNOWN_RESIDUALS, (),
            "every out-of-crate input is covered; prefer relocation/attribution over a "
            "new acknowledged residual (sq-z1xv8 closed the last one)",
        )

    def test_stale_acknowledgement_is_a_finding(self):
        acks = (audit.Residual("crate-a", "crates/nope/data", "matches nothing"),)
        r = self._audit([_ref("crate-a", "data/x")], [{"pattern": "data/**", "crates": ["crate-a"]}], acks=acks)
        self.assertFalse(r.ok)
        self.assertTrue(any("STALE" in f for f in r.findings))

    def test_crate_reading_safe_path_is_a_finding(self):
        entries = [{"pattern": "docs/**", "safe": True}]
        r = self._audit([_ref("crate-a", "docs/x.md")], entries)
        self.assertFalse(r.ok)
        self.assertTrue(any("SAFE-listed" in f for f in r.findings))

    def test_mapped_but_reader_not_listed_is_a_finding(self):
        entries = [{"pattern": "data/**", "crates": ["crate-b"]}]  # a reads it but not listed
        r = self._audit([_ref("crate-a", "data/x")], entries)
        self.assertFalse(r.ok)
        self.assertTrue(any("NOT to 'crate-a'" in f for f in r.findings))

    def test_sibling_read_covered_by_additional_readers(self):
        # sq-m4bxc: crate-a reads a file inside crate-c and is NOT in
        # closure(c) — normally a finding — but a `readers` map entry declaring
        # crate-a covers it (the selector unions crate-a into the affected set).
        entries = [{"pattern": "crates/c/**", "readers": ["crate-a"]}]
        r = self._audit([_ref("crate-a", "crates/c/rules/x.n3")], entries)
        self.assertTrue(r.ok, r.findings)
        self.assertIn(("crate-a", "crates/c/rules/x.n3", "additional-readers map"), r.covered)

    def test_sibling_read_not_in_readers_is_still_a_finding(self):
        # A `readers` entry that does NOT name the reader does not cover it.
        entries = [{"pattern": "crates/c/**", "readers": ["crate-b"]}]
        r = self._audit([_ref("crate-a", "crates/c/rules/x.n3")], entries)
        self.assertFalse(r.ok)
        self.assertTrue(any("reverse-dependency closure" in f for f in r.findings))


class AdditionalReadersMapTests(unittest.TestCase):
    """sq-m4bxc: the shipped map's `readers` entries validate + resolve.

    The residual sibling-read (sparq-reason -> sparq-solid/rules) is closed by an
    additional-readers entry; assert it is present, valid, and MONOTONE (never a
    trigger-shadow, never an ownership verdict).

    sq-3705: the secprop-vocabulary readers entries are GONE, and their
    absence is asserted below. They patched a real residual — sparq-zk and
    sparq-policy `include_str!`d sparq-trust's `secprop-ext.ttl` across package
    boundaries because a sparq-zk -> sparq-trust edge would be a cycle — but the
    reads themselves were removed: the vocabulary moved to the zero-dependency
    `sparq-secprop-vocab` leaf all three now depend on, so the ORDINARY reverse
    closure attributes it (see `test_secprop_vocab_change_selects_its_consumers`
    in test_ci_select.py)."""

    def test_shipped_map_has_the_solid_rules_readers_entry(self):
        readers_map = {
            e["pattern"]: e["readers"]
            for e in _real_map_entries() if "readers" in e
        }
        self.assertEqual(
            readers_map.get("crates/sparq-solid/rules/**"), ["sparq-reason"],
        )

    def test_secprop_readers_entries_are_retired(self):
        # sq-3705. A `readers` entry for either path would mean a
        # cross-package `include_str!` of the secprop vocabulary / annotation
        # graph came back — the thing #3705 deleted (it also broke `cargo package`
        # file inclusion for sparq-zk). Real cargo edges attribute these now.
        readers_map = {
            e["pattern"]: e["readers"]
            for e in _real_map_entries() if "readers" in e
        }
        for retired in (
            "crates/sparq-trust/ontologies/zkp-sparql/**",
            "crates/sparq-zk/ontologies/**",
            "crates/sparq-secprop-vocab/**",
        ):
            self.assertIsNone(
                readers_map.get(retired),
                f"{retired} has a readers entry again — a cross-package "
                "include_str! of the secprop vocabulary is back (sq-3705)",
            )

    def test_additional_readers_resolves_the_residual_path(self):
        entries = _real_map_entries()
        self.assertIn(
            "sparq-reason",
            cs.additional_readers("crates/sparq-solid/rules", entries),
        )

    def test_readers_entry_is_not_an_ownership_verdict(self):
        # A readers entry must never resolve as a `crates`/`safe` verdict.
        entries = _real_map_entries()
        self.assertIsNone(cs.apply_ownership_map("crates/sparq-solid/rules/wac.n3", entries))

    def test_validate_map_rejects_unknown_reader(self):
        problems = cs.validate_map(
            [{"pattern": "crates/x/**", "readers": ["nope"]}],
            members={"sparq-core"}, known_generated_roots={"crates/x"},
        )
        self.assertTrue(any("unknown readers crate" in p for p in problems))


class ScanRefsTests(unittest.TestCase):
    """The scanner finds escaping include_str! + manifest-join reads in a tempdir."""

    def test_scan_finds_escaping_reads(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # crate-a includes a sibling crate-b file and reads a repo-level dir.
            (root / "crates" / "crate-a" / "src").mkdir(parents=True)
            (root / "crates" / "crate-a" / "Cargo.toml").write_text('name = "crate-a"\n')
            (root / "crates" / "crate-b").mkdir(parents=True)
            (root / "crates" / "crate-b" / "Cargo.toml").write_text('name = "crate-b"\n')
            (root / "crates" / "crate-a" / "src" / "lib.rs").write_text(
                'const X: &str = include_str!("../../crate-b/data.ttl");\n'
                'const README: &str = include_str!("../README.md");\n'  # in-crate: ignored
            )
            (root / "crates" / "crate-a" / "tests").mkdir()
            (root / "crates" / "crate-a" / "tests" / "t.rs").write_text(
                'let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/data");\n'
            )
            # Source shared with `#[path]`: at the top level, inside an inline module (one
            # directory deeper) and in an example, whose runtime reads do not count.
            for name in ("top", "nested", "example"):
                (root / "crates" / "crate-b" / f"{name}.rs").write_text("")
            (root / "crates" / "crate-a" / "src" / "shared.rs").write_text(
                '#[path = "../../crate-b/top.rs"]\nmod top;\n'
                'mod inline {\n    #[path = "../../../crate-b/nested.rs"]\n    mod nested;\n}\n'
            )
            (root / "crates" / "crate-a" / "examples").mkdir()
            (root / "crates" / "crate-a" / "examples" / "e.rs").write_text(
                '#[path = "../../crate-b/example.rs"]\nmod example;\n'
                'let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/only");\n'
            )
            # Reads the join scan does not follow: through a variable, from a directory above
            # the crate, relative to the working directory, and other attribute spellings.
            shapes = {
                "variable": 'let root = Path::new(env!("CARGO_MANIFEST_DIR"));\nroot.join("../crate-b/variable.txt");',
                "parent": 'let r = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();\nr.join("crate-b/parent.txt");',
                "ancestors": 'let r = std::env::var("CARGO_MANIFEST_DIR").ancestors().nth(2).unwrap();\n'
                             'r.join("notes/ancestors.txt");',
                "climb": 'let r = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");\nr.join("notes/climb.txt");',
                "cwd": 'std::fs::read_to_string("../crate-b/cwd.txt");',
                "holder": 'let r = env!("CARGO_MANIFEST_DIR");\nformat!("{r}/../crate-b/holder.txt");',
                "slash": 'let p = env!("CARGO_MANIFEST_DIR").to_string() + dir + "/../crate-b/slash.txt";',
                "plain": 'include!("../../crate-b/plain.txt");',
                "raw": 'include_str! [r"../../crate-b/raw.txt"];',
                "cfg": '#[cfg_attr(feature = "x", path = "../../crate-b/cfg.txt")]\nmod cfg;',
            }
            (root / "notes").mkdir()
            for name, code in shapes.items():
                (root / ("notes" if "notes/" in code else "crates/crate-b") / f"{name}.txt").write_text("")
                (root / "crates" / "crate-a" / "tests" / f"{name}.rs").write_text(code + "\n")
            (root / "crates" / "crate-a" / "tests" / "quiet.rs").write_text(
                '// see "../crate-b/quiet.txt"\nlet a = ["../..", "../../../etc/passwd", "../crate-b/absent.txt", "a/../.."];\n')
            # The crate's own README, whose path would name the root one from the crate directory.
            (root / "README.md").write_text("")
            (root / "crates" / "crate-a" / "src" / "inner").mkdir()
            (root / "crates" / "crate-a" / "src" / "inner" / "quiet.rs").write_text(
                'const R: &str = include_str!("../../README.md");\n')
            (root / "crates" / "crate-b" / "quiet.txt").write_text("")
            roots = audit.enumerate_crates(str(root))
            refs = audit.scan_refs(str(root), roots)
            resolved = {(r.crate, r.resolved) for r in refs}
            for name, code in shapes.items():
                where = "notes" if "notes/" in code else "crates/crate-b"
                self.assertIn(("crate-a", f"{where}/{name}.txt"), resolved)
            self.assertFalse({r.resolved for r in refs if r.src.endswith("quiet.rs")})
            for name in ("top", "nested", "example"):
                self.assertIn(("crate-a", f"crates/crate-b/{name}.rs"), resolved)
            self.assertNotIn(("crate-a", "runtime/only"), resolved)
            self.assertIn(("crate-a", "crates/crate-b/data.ttl"), resolved)
            self.assertIn(("crate-a", "corpus/data"), resolved)
            # The in-crate README include must NOT be reported.
            self.assertNotIn(("crate-a", "crates/crate-a/README.md"), resolved)


class SymlinkScanTests(unittest.TestCase):
    """m5: a path inside a crate only BY NAME is read from wherever it really is."""

    def _refs(self, build) -> set[tuple[str, str]]:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "crates/crate-a/src").mkdir(parents=True)
            (root / "crates/crate-a/Cargo.toml").write_text('name = "crate-a"\n')
            (root / "crates/crate-a/src/lib.rs").write_text("")
            (root / "shared").mkdir()
            build(root)
            return {(r.crate, r.resolved)
                    for r in audit.scan_refs(str(root), audit.enumerate_crates(str(root)))}

    def test_a_source_file_linked_in_from_outside_is_an_out_of_crate_input(self):
        def build(root: Path) -> None:
            (root / "shared/net.rs").write_text("pub fn f() {}\n")
            (root / "crates/crate-a/src/net.rs").symlink_to("../../../shared/net.rs")
        self.assertIn(("crate-a", "shared/net.rs"), self._refs(build))

    def test_a_linked_directory_is_walked_and_its_reads_are_found(self):
        """`os.walk` does not open a directory symlink by default, so everything a
        linked-in module reads would go unaudited."""
        def build(root: Path) -> None:
            (root / "shared/mod").mkdir()
            (root / "shared/mod/read.rs").write_text(
                'const X: &str = include_str!("../../../../corpus/data.ttl");\n')
            (root / "corpus").mkdir()
            (root / "corpus/data.ttl").write_text("")
            (root / "crates/crate-a/src/linked").symlink_to("../../../shared/mod")
        refs = self._refs(build)
        self.assertIn(("crate-a", "shared/mod/read.rs"), refs)
        self.assertIn(("crate-a", "corpus/data.ttl"), refs)

    def test_a_link_that_stays_inside_the_crate_is_not_an_input(self):
        def build(root: Path) -> None:
            (root / "crates/crate-a/src/real.rs").write_text("")
            (root / "crates/crate-a/src/alias.rs").symlink_to("real.rs")
        self.assertEqual(self._refs(build), set())

    def test_a_link_that_points_at_its_own_parent_does_not_loop(self):
        def build(root: Path) -> None:
            (root / "crates/crate-a/src/loop").symlink_to("..")
        self._refs(build)  # returns at all


class RootLiteralScanTests(unittest.TestCase):
    """Reads of the four roots a full-run trigger does NOT prove coverage for.

    `.github/`, `scripts/`, `supply-chain/` and `deny.toml` are the roots the required
    check may treat as having no Rust effect, so a crate that reads one of them must be
    attributed in the map — and the scan that finds such a read has to see the shapes a
    `..`-climbing literal scan cannot: a bare join segment, a path inside a shell line
    with spaces in it, a path behind a format placeholder, and a build script the
    manifest renamed.
    """

    def _scan(self, sources: dict[str, str], manifest: str = 'name = "crate-a"\n',
              extra: tuple[str, ...] = ()) -> set[tuple[str, str]]:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "crates" / "crate-a").mkdir(parents=True)
            (root / "crates" / "crate-a" / "Cargo.toml").write_text(manifest)
            for name in ("scripts", ".github/workflows", "supply-chain"):
                (root / name).mkdir(parents=True)
            (root / "scripts" / "fetch-x.sh").write_text("")
            (root / ".github" / "workflows" / "nightly.yml").write_text("")
            (root / "supply-chain" / "audits.toml").write_text("")
            (root / "deny.toml").write_text("")
            for rel, code in sources.items():
                path = root / "crates" / "crate-a" / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(code)
            for rel in extra:
                (root / "crates" / "crate-a" / rel).parent.mkdir(parents=True, exist_ok=True)
                (root / "crates" / "crate-a" / rel).write_text("")
            roots = audit.enumerate_crates(str(root))
            return {(r.crate, r.resolved) for r in audit.scan_refs(str(root), roots)}

    def test_bare_join_segment_is_a_read_of_the_root(self):
        found = self._scan({"tests/t.rs": 'let p = repo_root().join("scripts").join(name);\n'})
        self.assertIn(("crate-a", "scripts"), found)

    def test_path_inside_a_shell_line_is_found(self):
        found = self._scan({"tests/t.rs":
                            'Command::new("bash").current_dir("../..")\n'
                            '    .args(["-c", "cd ../.. && ./scripts/fetch-x.sh --check"]);\n'})
        self.assertIn(("crate-a", "scripts/fetch-x.sh"), found)

    def test_placeholder_prefixed_path_is_found(self):
        found = self._scan({"tests/t.rs": 'format!("{root}/.github/workflows/nightly.yml");\n'})
        self.assertIn(("crate-a", ".github/workflows/nightly.yml"), found)

    def test_supply_chain_and_deny_are_found(self):
        found = self._scan({"tests/t.rs": 'read("supply-chain/audits.toml"); read("deny.toml");\n'})
        self.assertIn(("crate-a", "supply-chain/audits.toml"), found)
        self.assertIn(("crate-a", "deny.toml"), found)

    def test_renamed_build_script_is_scanned(self):
        """`build = "build/main.rs"`: a build script the `build.rs` scan never opens."""
        found = self._scan({"build/main.rs": 'println!("cargo:rerun-if-changed=scripts/fetch-x.sh");\n',
                            "build/helper.rs": 'let _ = "supply-chain/audits.toml";\n'},
                           manifest='name = "crate-a"\nbuild = "build/main.rs"\n')
        self.assertIn(("crate-a", "scripts/fetch-x.sh"), found)
        self.assertIn(("crate-a", "supply-chain/audits.toml"), found)

    def test_a_renamed_build_script_is_invisible_without_the_manifest_key(self):
        """The same file, with no `build =` key: outside every scanned sub-tree."""
        found = self._scan({"build/main.rs": 'let _ = "scripts/fetch-x.sh";\n'})
        self.assertNotIn(("crate-a", "scripts/fetch-x.sh"), found)

    def test_comments_and_absent_paths_are_not_reads(self):
        found = self._scan({"tests/t.rs":
                            '//! see scripts/fetch-x.sh for the pin\n'
                            '// run .github/workflows/nightly.yml\n'
                            'let _ = "scripts/absent.sh";\n'
                            'let _ = "my-scripts/fetch-x.sh";\n'})
        self.assertFalse({r for r in found if r[1] != "crates/crate-a"}, found)


class CommandLineTests(unittest.TestCase):
    """The audit of the real workspace is a step of ci-fast.yml and ci-main.yml. This is its
    exit code over a small one."""

    def test_only_an_audit_that_saw_a_covered_read_passes(self):
        meta = {"workspace_root": "/repo", "packages": [_pkg("crate-a")],
                "workspace_members": [_pkg("crate-a")["id"]]}
        for source, entry, code in (
                ('include_str!("../../../data/x.ttl");', 'pattern = "data/**"\ncrates = ["crate-a"]', 0),
                ('include_str!("../../../data/x.ttl");', 'pattern = "other/**"\nsafe = true', 1),
                ("fn f() {}", 'pattern = "data/**"\ncrates = ["crate-a"]', 1)):
            with self.subTest(source=source, entry=entry), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                for path, text in (("crates/crate-a/Cargo.toml", 'name = "crate-a"\n'),
                                   ("crates/crate-a/src/lib.rs", source), ("data/x.ttl", ""),
                                   ("ci/path-ownership.toml", f"[[map]]\n{entry}\n"),
                                   ("meta.json", json.dumps(meta))):
                    (root / path).parent.mkdir(parents=True, exist_ok=True)
                    (root / path).write_text(text)
                with contextlib.redirect_stdout(io.StringIO()):
                    got = audit.main(["--repo-root", tmp, "--metadata-file", str(root / "meta.json")])
                self.assertEqual(got, code)


if __name__ == "__main__":
    unittest.main(verbosity=2)
