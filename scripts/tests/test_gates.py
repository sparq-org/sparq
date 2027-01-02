#!/usr/bin/env python3
# Hermetic tests for the proactive merge-gate scripts G1/G2/G6 (beads
# sq-ncvq.4 + sq-ncvq.5 + sq-ncvq.9, epic sq-ncvq).
#
# Hermetic w.r.t. git/network: imports scripts/gate-new-crate.py +
# scripts/gate-api-skill.py + scripts/check-config-documented.py and drives their
# pure evaluate()/main() entry points against FIXTURE diff listings. NO live git
# and NO subprocess — the evaluate()-level tests inject every git/subprocess fact
# (crate stub status, bench registration, `pub`-diff heuristic, G6 net-added knob
# tokens + documented-token sets) via the *_overrides kwargs, and main() is driven
# with --changed-files fixtures + --dry-run so it never shells out.
# (Caveat: the main() smoke tests call main() WITHOUT overrides, so they may still
# consult the in-repo bench/benchmarks.d/ or the crate READMEs/SKILL.md on disk —
# those are committed files, not git/network state, so the runs stay deterministic.)
#
# Run:  python3 scripts/tests/test_gates.py
# (stdlib only; no pytest required — also discoverable by `pytest`.)

from __future__ import annotations

import importlib.util
import json
import os
import re
import sys
import tempfile
import unittest
from contextlib import chdir
from pathlib import Path
from unittest.mock import patch

REPO_ROOT = Path(__file__).resolve().parent.parent.parent


def _load(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, REPO_ROOT / "scripts" / filename)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


g1 = _load("gate_new_crate", "gate-new-crate.py")
g2 = _load("gate_api_skill", "gate-api-skill.py")
g6 = _load("check_config_documented", "check-config-documented.py")


def _statused(added: list[str], modified: list[str] | None = None) -> list[str]:
    """Build a `git diff --name-status`-style fixture listing."""
    lines = [f"A\t{p}" for p in added]
    lines += [f"M\t{p}" for p in (modified or [])]
    return lines


def _write(tmp: Path, name: str, lines: list[str]) -> str:
    p = tmp / name
    p.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return str(p)


# --------------------------------------------------------------------------- #
# G1 — new-crate-completeness
# --------------------------------------------------------------------------- #
class G1Test(unittest.TestCase):
    def test_new_crate_with_nothing_else_fails(self):
        changed, added = g1.parse_status_lines(
            _statused(["crates/sparq-foo/Cargo.toml"])
        )
        violations = g1.evaluate(
            changed,
            added,
            stub_overrides={"sparq-foo": False},
            bench_overrides={"sparq-foo": False},
        )
        self.assertEqual(len(violations), 1)
        crate, missing = violations[0]
        self.assertEqual(crate, "sparq-foo")
        # All three artifacts are missing: README, bench, SKILL.
        self.assertEqual(len(missing), 3)
        joined = " ".join(missing)
        self.assertIn("README", joined)
        self.assertIn("benchmark", joined)
        self.assertIn("SKILL.md", joined)

    def test_new_crate_with_bench_readme_skill_passes(self):
        added = ["crates/sparq-foo/Cargo.toml", "crates/sparq-foo/README.md"]
        modified = ["skills/sparq-foo/SKILL.md", "bench/benchmarks.d/foo.toml"]
        changed, added_paths = g1.parse_status_lines(_statused(added, modified))
        violations = g1.evaluate(
            changed,
            added_paths,
            stub_overrides={"sparq-foo": False},
            bench_overrides={"sparq-foo": True},
        )
        self.assertEqual(violations, [])

    def test_real_package_uses_the_same_coverage_rules_as_the_registry(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = root / "crates/sparq-foo/Cargo.toml"
            manifest.parent.mkdir(parents=True)
            manifest.write_text('[package]\nname = "actual-name"\n')
            folder = root / "benchmarks.d"
            folder.mkdir()
            reg = folder / "actual-name.toml"
            with patch.object(g1, "REPO_ROOT", root), patch.object(g1, "BENCH_REGISTRY", folder):
                self.assertFalse(g1.crate_is_stub("sparq-foo", []))
                reg.write_text('[[benchmark]]\nid = "actual-name-suite"\nstatus = "ok"\n'
                               'crates = ["actual-name", "another"]')
                self.assertTrue(g1.crate_has_registered_bench("sparq-foo"))
                reg.write_text('[crate_exemptions]\nactual-name = "Covered through another"')
                self.assertTrue(g1.crate_has_registered_bench("sparq-foo"))
                reg.write_text('[crate_exemptions]\nactual-name = " "')
                self.assertFalse(g1.crate_has_registered_bench("sparq-foo"))
                manifest.write_text('[package]\nname = "actual-name"\npublish = []')
                self.assertTrue(g1.crate_is_stub("sparq-foo", []))

    def test_stub_crate_needs_only_readme(self):
        # publish = false → bench + SKILL are waived; README still required.
        added = ["crates/sparq-foo/Cargo.toml", "crates/sparq-foo/README.md"]
        changed, added_paths = g1.parse_status_lines(_statused(added))
        violations = g1.evaluate(
            changed,
            added_paths,
            stub_overrides={"sparq-foo": True},
            bench_overrides={"sparq-foo": False},
        )
        self.assertEqual(violations, [])

    def test_stub_crate_missing_readme_still_fails(self):
        changed, added = g1.parse_status_lines(
            _statused(["crates/sparq-foo/Cargo.toml"])
        )
        violations = g1.evaluate(
            changed, added, stub_overrides={"sparq-foo": True}
        )
        self.assertEqual(len(violations), 1)
        _, missing = violations[0]
        self.assertEqual(len(missing), 1)
        self.assertIn("README", missing[0])

    def test_no_new_crate_passes(self):
        changed, added = g1.parse_status_lines(
            _statused([], ["crates/sparq-cli/src/main.rs"])
        )
        self.assertEqual(g1.evaluate(changed, added), [])

    def test_changed_not_added_cargo_does_not_trigger(self):
        # An edit to an EXISTING crate's Cargo.toml is not a "new crate".
        changed, added = g1.parse_status_lines(
            _statused([], ["crates/sparq-cli/Cargo.toml"])
        )
        self.assertEqual(g1.added_crates(added), [])
        self.assertEqual(g1.evaluate(changed, added), [])

    def test_copied_crate_counts_as_added(self):
        # `git diff -C` reports a newly-introduced path as a copy
        # (`C`/`C100`, "C<score>\t<old>\t<new>"); the destination must still be
        # treated as added so a copy can't evade new-crate detection.
        changed, added = g1.parse_status_lines(
            ["C100\tcrates/sparq-old/Cargo.toml\tcrates/sparq-new/Cargo.toml"]
        )
        self.assertIn("crates/sparq-new/Cargo.toml", added)
        self.assertEqual(g1.added_crates(added), ["sparq-new"])


# --------------------------------------------------------------------------- #
# G2 — public-api → skill
# --------------------------------------------------------------------------- #
class G2Test(unittest.TestCase):
    # G2 now fires ONLY on a NET `pub `-item signature change in a
    # published crate's src/** (no more blanket binding-crate trip). The
    # evaluate()-level tests inject the pub_api_changed verdict via pub_overrides
    # so they stay hermetic (no live git); the _scan_pub_diff tests exercise the
    # added/removed-multiset logic directly.

    def test_skill_basename_and_status(self):
        self.assertFalse(g2.skill_touched(["skills/cli/OLD_SKILL.md"]))
        for line in ("D\tskills/cli/SKILL.md", "R100\tskills/cli/SKILL.md\tarchive/SKILL.md"):
            self.assertFalse(g2.skill_touched(g2.parse_paths([line])))
        self.assertTrue(g2.skill_touched(g2.parse_paths(["M\tskills/cli/SKILL.md"])))

    def test_renamed_out_of_src(self):
        old = "crates/example/src/public api.rs"
        self.assertIn(old, g2.parse_paths([f"R100\t{old}\tarchive/api.rs"]))
        self.assertNotIn(old, g2.parse_paths([f"C100\t{old}\tarchive/api.rs"]))

    def test_live_deletion_and_literal_path(self):
        path = "crates/example/src/space name.rs"
        result = g2.subprocess.CompletedProcess([], 0, stdout=f"D\0{path}\0D\0skills/a/SKILL.md\0")
        with patch.object(g2.subprocess, "run", return_value=result) as run:
            self.assertEqual(g2.git_changed("main"), [path])
            self.assertIn("-z", run.call_args.args[0])
            self.assertIn("--no-renames", run.call_args.args[0])
            g2.pub_diff_lines(path, "main")
            self.assertIn("--literal-pathspecs", run.call_args.args[0])

    def test_live_diff_uses_head_manifest(self):
        path = "crates/example/src/lib.rs"
        with patch.object(g2, "git_changed", return_value=[path]), \
             patch.object(g2, "pub_api_changed", return_value=True), \
             patch.object(g2.subprocess, "run", return_value=g2.subprocess.CompletedProcess(
                 [], 0, stdout="[package]\npublish = false\n")) as run:
            self.assertEqual(g2.main(["--base", "HEAD"]), 0)
        self.assertIn("HEAD:crates/example/Cargo.toml", run.call_args.args[0])

    def test_publish_setting_belongs_to_package(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(g2, "REPO_ROOT", Path(tmp)):
            cargo = Path(tmp) / "crates/example/Cargo.toml"
            cargo.parent.mkdir(parents=True)
            cargo.write_text('[package]\nname = "example"\n[package.metadata]\npublish = false\n')
            self.assertTrue(g2.crate_is_published("example"))
            cargo.write_text('[package]\npublish = false\n')
            self.assertFalse(g2.crate_is_published("example"))

    def test_unpublished_crate(self):
        path = "crates/example/src/lib.rs"
        with patch.object(g2, "crate_is_published", return_value=False):
            self.assertEqual(g2.evaluate([path], [], "main", pub_overrides={path: True}), (True, []))

    def test_failed_diff_is_an_error(self):
        error = g2.subprocess.CalledProcessError(1, "git", stderr="bad ref")
        with patch.object(g2.subprocess, "run", side_effect=error), self.assertRaises(SystemExit) as caught:
            g2.pub_diff_lines("crates/example/src/lib.rs", "main")
        self.assertEqual(caught.exception.code, 2)

    def test_server_pub_change_without_skill_fails(self):
        # A real pub-item change in a binding crate's src, no SKILL → FAIL.
        path = "crates/sparq-server/src/routes.rs"
        ok, hits = g2.evaluate(
            [path], labels=[], base="main", pub_overrides={path: True}
        )
        self.assertFalse(ok)
        self.assertIn(path, hits)

    def test_server_pub_change_with_skill_passes(self):
        path = "crates/sparq-server/src/routes.rs"
        ok, _ = g2.evaluate(
            [path, "skills/http-server/SKILL.md"],
            labels=[],
            base="main",
            pub_overrides={path: True},
        )
        self.assertTrue(ok)

    def test_binding_crate_comment_only_change_passes(self):
        # REGRESSION (blocked #250): a comment-/attribute-only edit to a
        # BINDING crate's src is NOT a public-surface change — it must PASS even
        # without a SKILL.md. pub_overrides={...: False} models "no net pub change".
        path = "crates/sparq-cli/src/main.rs"
        ok, hits = g2.evaluate(
            [path], labels=[], base="main", pub_overrides={path: False}
        )
        self.assertTrue(ok)
        self.assertEqual(hits, [])

    def test_ci_only_change_passes(self):
        # REGRESSION (#244 framing): a PR that touches NO crates/*/src/**
        # — only CI workflows / tests / non-src files — can never reach the `pub`
        # check, so G2 always passes. No pub_overrides needed: these paths never hit
        # git because _CRATE_SRC_RE rejects them.
        changed = [
            ".github/workflows/feature-matrix.yml",
            "crates/sparq-reason/tests/explain_owl.rs",
            "compliance/asvs/gap-register.md",
        ]
        ok, hits = g2.evaluate(changed, labels=[], base="main")
        self.assertTrue(ok)
        self.assertEqual(hits, [])

    def test_pub_item_relocation_does_not_trip(self):
        # REGRESSION (mis-fired #244): a pure relocation of a pub item —
        # the identical signature added once and removed once within a file — is
        # net-zero and must NOT count as a public-API change. Drive the pure
        # _scan_pub_diff + pub_api_changed multiset logic directly.
        diff = [
            "--- a/crates/sparq-reason/src/explain.rs",
            "+++ b/crates/sparq-reason/src/explain.rs",
            "@@ -257,1 +257,1 @@",
            "+pub fn n3_proof_tree(",
            "@@ -327,1 +400,0 @@",
            "-pub fn n3_proof_tree(",
        ]
        added, removed = g2._scan_pub_diff(diff)
        self.assertEqual(sorted(added), sorted(removed))  # cancels out
        # And a genuinely NEW export does trip (added with no matching removal).
        diff2 = [
            "+++ b/crates/sparq-core/src/store.rs",
            "+pub fn brand_new_export() {}",
        ]
        added2, removed2 = g2._scan_pub_diff(diff2)
        self.assertNotEqual(sorted(added2), sorted(removed2))

    def test_rustfmt_line_wrap_does_not_trip(self):
        # REGRESSION (false-positive, tripped #469 — bead sq-5x2i): a
        # one-shot `cargo fmt` LINE-WRAPS a long `pub fn` signature. The diff
        # REMOVES the single-line form and ADDS the multi-line wrapped form (same
        # tokens, only rustfmt whitespace + an inserted trailing comma). The two
        # must canonicalise EQUAL so a pure reformat is NOT a public-surface change
        # — no `skill-not-needed` label needed on fmt-only PRs. This is the exact
        # `compress_chunks` reflow from #469 (crates/sparq-parse/src/lib.rs).
        diff = [
            "--- a/crates/sparq-parse/src/lib.rs",
            "+++ b/crates/sparq-parse/src/lib.rs",
            "@@ -40,7 +40,12 @@",
            "-pub fn compress_chunks<S: AsRef<[u8]> + Sync>(chunks: &[S], codec: "
            "&Codec, mode: Mode) -> io::Result<Vec<Vec<u8>>> {",
            "+pub fn compress_chunks<S: AsRef<[u8]> + Sync>(",
            "+    chunks: &[S],",
            "+    codec: &Codec,",
            "+    mode: Mode,",
            "+) -> io::Result<Vec<Vec<u8>>> {",
            "     match mode {",
        ]
        added, removed = g2._scan_pub_diff(diff)
        self.assertEqual(sorted(added), sorted(removed))  # reflow cancels out
        self.assertFalse(g2._pad.diff_has_net_pub_change(diff))

    def test_rustfmt_unwrap_does_not_trip(self):
        # The symmetric direction: rustfmt UN-wraps a previously wrapped
        # signature (removes the multi-line form, adds the one-liner). Same key.
        diff = [
            "+++ b/crates/sparq-parse/src/lib.rs",
            "-pub fn gzip_single_member<S: AsRef<[u8]>>(",
            "-    chunks: &[S],",
            "-    level: u32,",
            "-    mode: Mode,",
            "-) -> io::Result<Vec<Vec<u8>>> {",
            "+pub fn gzip_single_member<S: AsRef<[u8]>>(chunks: &[S], level: u32, "
            "mode: Mode) -> io::Result<Vec<Vec<u8>>> {",
        ]
        self.assertFalse(g2._pad.diff_has_net_pub_change(diff))

    def test_real_signature_change_still_trips_after_normalize(self):
        # Normalisation must NOT mask a GENUINE signature change: if a
        # param TYPE actually changes (Mode -> FastMode), the wrapped-added key
        # differs from the one-line-removed key and the gate still fires.
        diff = [
            "+++ b/crates/sparq-parse/src/lib.rs",
            "-pub fn compress_chunks<S: AsRef<[u8]> + Sync>(chunks: &[S], codec: "
            "&Codec, mode: Mode) -> io::Result<Vec<Vec<u8>>> {",
            "+pub fn compress_chunks<S: AsRef<[u8]> + Sync>(",
            "+    chunks: &[S],",
            "+    codec: &Codec,",
            "+    mode: FastMode,",
            "+) -> io::Result<Vec<Vec<u8>>> {",
        ]
        self.assertTrue(g2._pad.diff_has_net_pub_change(diff))

    def test_wrapped_use_and_const_reflow_cancel(self):
        # Wrapping is not fn-only: a long `pub use` re-export and a
        # `pub const` can reflow too. The `;`/`=` terminators must close the
        # accumulation and the keys must cancel against the one-line forms.
        use_diff = [
            "+++ b/crates/sparq-core/src/lib.rs",
            "-pub use crate::store::{Alpha, Beta, Gamma, Delta, Epsilon, Zeta};",
            "+pub use crate::store::{",
            "+    Alpha, Beta, Gamma, Delta, Epsilon, Zeta,",
            "+};",
        ]
        self.assertFalse(g2._pad.diff_has_net_pub_change(use_diff))

    def test_wrapped_where_clause_reflow_cancels(self):
        # rustfmt commonly hoists a `where`-clause onto its own lines
        # and adds a trailing comma after the last bound — which lands right
        # before the body `{`. The wrapped and one-line forms must canonicalise
        # equal (trailing comma before `{` dropped), but a GENUINE bound change
        # (Send -> Sync) must still trip.
        reflow = [
            "+++ b/crates/x/src/a.rs",
            "-pub fn f<T>(x: T) -> T where T: Clone + Send {",
            "+pub fn f<T>(x: T) -> T",
            "+where",
            "+    T: Clone + Send,",
            "+{",
        ]
        self.assertFalse(g2._pad.diff_has_net_pub_change(reflow))
        changed = [
            "+++ b/crates/x/src/a.rs",
            "-pub fn f<T>(x: T) -> T where T: Clone + Send {",
            "+pub fn f<T>(x: T) -> T",
            "+where",
            "+    T: Clone + Sync,",
            "+{",
        ]
        self.assertTrue(g2._pad.diff_has_net_pub_change(changed))

    def test_wrapped_tuple_struct_reflow_cancels(self):
        # A long tuple-struct (terminates at `;`, not a body `{`) that
        # rustfmt wraps one field per line must also cancel against its one-liner.
        diff = [
            "+++ b/crates/x/src/a.rs",
            "-pub struct P(pub u64, pub u64, pub u64, pub u64, pub u64, pub u64);",
            "+pub struct P(",
            "+    pub u64,",
            "+    pub u64,",
            "+    pub u64,",
            "+    pub u64,",
            "+    pub u64,",
            "+    pub u64,",
            "+);",
        ]
        self.assertFalse(g2._pad.diff_has_net_pub_change(diff))

    def test_normalize_signature_is_wrap_invariant(self):
        # Unit-level: the canonical key is identical for the one-line
        # and wrapped forms (whitespace stripped + trailing comma dropped).
        one = "pub fn f<T: Clone>(a: T, b: T) -> Vec<T> {"
        wrapped = "pub fn f<T: Clone>( a: T, b: T, ) -> Vec<T> {"
        self.assertEqual(
            g2._pad.normalize_signature(one),
            g2._pad.normalize_signature(wrapped),
        )

    def test_pub_item_regex_matches_all_item_forms_excludes_restricted(self):
        # The pub-item pattern must match every exported FORM
        # (fn/struct/enum/trait/const/type/mod/use) but NOT restricted
        # visibilities (`pub(crate)`/`pub(super)`/`pub(in …)`) nor a struct
        # `pub` field. Guard against silent drift of the source pattern.
        for exported in (
            "+pub fn foo()",
            "-pub use crate::X;",
            "+    pub struct S",
            "+pub enum E {",
            "-pub trait T {",
            "+pub const C: u8 = 0;",
            "+pub type Alias = u8;",
            "+pub mod m;",
        ):
            self.assertTrue(g2._PUB_ITEM_RE.match(exported), exported)
        for not_an_export in (
            "+pub(crate) fn foo()",
            "-pub(super) struct S",
            "+    pub(in crate::a) const X: u8 = 0;",
            "+    pub name: String,",  # struct field, not an item
            "+publicize();",  # `pub` not a whole word
        ):
            self.assertFalse(g2._PUB_ITEM_RE.match(not_an_export), not_an_export)

    def test_public_signature_in_diff_context(self):
        changed = g2._pad.diff_has_net_pub_change
        self.assertTrue(changed(["-pub fn f(", "+    pub fn f(", "     a: u8,",
                                 "-    b: u8,", "+    b: u16,", " ) {"]))
        self.assertFalse(changed([" pub fn f(", "-    a: u8,", "+ a: u8,", " ) {"]))
        self.assertFalse(changed(["-pub fn f() { old() }", "+pub fn f() { new() }"]))
        self.assertTrue(changed(["+pub async fn read() {}"]))
        self.assertTrue(changed(['-pub unsafe extern "C" fn read() {}']))

    def test_inline_module_stops_at_opening_brace(self):
        self.assertFalse(g2._pad.diff_has_net_pub_change([
            "-pub mod m {", "-    fn old() {}", "+ pub mod m {", "+    fn new() {}", " }"]))

    def test_return_type_const_argument_is_part_of_signature(self):
        self.assertTrue(g2._pad.diff_has_net_pub_change([
            "-pub fn f() -> A<{ N + 1 }> {", "+pub fn f() -> A<{ N + 2 }> {"]))

    def test_cli_change_suppressed_by_skill_not_needed_label(self):
        # Even a real pub change is suppressed by the escape-hatch label.
        path = "crates/sparq-cli/src/main.rs"
        ok, _ = g2.evaluate(
            [path],
            labels=["skill-not-needed"],
            base="main",
            pub_overrides={path: True},
        )
        self.assertTrue(ok)

    def test_published_crate_pub_change_without_skill_fails(self):
        # A pub API change in a published (non-binding) crate is in scope.
        path = "crates/sparq-core/src/store.rs"
        ok, hits = g2.evaluate(
            [path], labels=[], base="main", pub_overrides={path: True}
        )
        # crate_is_published reads disk; sparq-core has no publish=false, so it's
        # published. The injected pub_override makes it a pub change.
        self.assertFalse(ok)
        self.assertIn(path, hits)

    def test_published_crate_nonpub_change_passes(self):
        # A non-pub internal change is NOT a public surface.
        path = "crates/sparq-core/src/internal.rs"
        ok, hits = g2.evaluate(
            [path], labels=[], base="main", pub_overrides={path: False}
        )
        self.assertTrue(ok)
        self.assertEqual(hits, [])

    def test_non_surface_change_passes(self):
        ok, hits = g2.evaluate(
            ["research/notes.md", "bench/watdiv/run.sh"], labels=[], base="main"
        )
        self.assertTrue(ok)
        self.assertEqual(hits, [])


# --------------------------------------------------------------------------- #
# G6 — new-config/flag → docs
# --------------------------------------------------------------------------- #
class G6Test(unittest.TestCase):
    # G6 fires on a NET-added CLI flag literal / SPARQ_* env var in a
    # sparq-cli|sparq-server src file that no docs surface documents. The
    # evaluate()-level tests inject the net-added-knob set (code_knobs), the
    # docs-added set (doc_added) and the on-disk documented set (doc_disk) so they
    # stay hermetic (no live git, no disk). The token-extraction + net-diff helpers
    # are exercised directly.

    SERVER_MAIN = "crates/sparq-server/src/main.rs"
    CLI_MAIN = "crates/sparq-cli/src/main.rs"

    def test_git_paths(self):
        path = "crates/sparq-cli/src/café file.rs"
        with patch.object(g6.subprocess, "run") as run:
            run.return_value.stdout = "D\0gone\0R090\0old\0" + path + "\0"
            self.assertEqual(g6.git_diff("main"), (["gone", path], []))
            self.assertIn("-z", run.call_args.args[0])

    def test_diff_failure_is_not_a_clean_diff(self):
        error = g6.subprocess.CalledProcessError(1, "git diff", stderr="bad ref")
        with patch.object(g6.subprocess, "run", side_effect=error), self.assertRaises(SystemExit) as e:
            g6.git_added_knobs(self.CLI_MAIN, "missing")
        self.assertEqual(e.exception.code, 2)

    def test_deleted_and_renamed_code(self):
        changed, _ = g6.parse_status_lines(["D\t" + self.CLI_MAIN, "R099\told\t" + self.SERVER_MAIN])
        self.assertEqual(g6.config_src_changes(changed), [self.CLI_MAIN, self.SERVER_MAIN])
        self.assertEqual(g6.scan_added_knobs(['--- a/SPARQ_PATH', '+++ b/SPARQ_PATH',
                                            '-"--gone"', '+"--new"']), {"--new"})

    def test_new_flag_without_docs_fails(self):
        ok, undoc = g6.evaluate(
            [self.SERVER_MAIN],
            labels=[],
            base="main",
            code_knobs={self.SERVER_MAIN: {"--new-knob"}},
            doc_added=set(),
            doc_disk=set(),
        )
        self.assertFalse(ok)
        self.assertEqual([k for k, _ in undoc], ["--new-knob"])
        self.assertEqual(undoc[0][1], self.SERVER_MAIN)

    def test_new_flag_documented_in_same_diff_passes(self):
        # The same PR adds the flag to the crate README → documented.
        ok, undoc = g6.evaluate(
            [self.SERVER_MAIN, "crates/sparq-server/README.md"],
            labels=[],
            base="main",
            code_knobs={self.SERVER_MAIN: {"--new-knob"}},
            doc_added={"--new-knob"},
            doc_disk=set(),
        )
        self.assertTrue(ok)
        self.assertEqual(undoc, [])

    def test_new_flag_documented_in_skill_in_same_diff_passes(self):
        ok, undoc = g6.evaluate(
            [self.CLI_MAIN, "skills/cli/SKILL.md"],
            labels=[],
            base="main",
            code_knobs={self.CLI_MAIN: {"--new-knob"}},
            doc_added={"--new-knob"},
            doc_disk=set(),
        )
        self.assertTrue(ok)
        self.assertEqual(undoc, [])

    def test_new_env_var_without_docs_fails(self):
        ok, undoc = g6.evaluate(
            [self.CLI_MAIN],
            labels=[],
            base="main",
            code_knobs={self.CLI_MAIN: {"SPARQ_NEW_THING"}},
            doc_added=set(),
            doc_disk=set(),
        )
        self.assertFalse(ok)
        self.assertEqual([k for k, _ in undoc], ["SPARQ_NEW_THING"])

    def test_knob_already_documented_on_disk_passes(self):
        # A rewire of an EXISTING flag whose name is already written down on disk
        # (the README/SKILL was not touched in this PR) is still covered.
        ok, undoc = g6.evaluate(
            [self.SERVER_MAIN],
            labels=[],
            base="main",
            code_knobs={self.SERVER_MAIN: {"--audit-log"}},
            doc_added=set(),
            doc_disk={"--audit-log"},
        )
        self.assertTrue(ok)
        self.assertEqual(undoc, [])

    def test_config_internal_label_suppresses(self):
        ok, undoc = g6.evaluate(
            [self.SERVER_MAIN],
            labels=["config-internal"],
            base="main",
            code_knobs={self.SERVER_MAIN: {"--secret-internal"}},
            doc_added=set(),
            doc_disk=set(),
        )
        self.assertTrue(ok)
        self.assertEqual(undoc, [])

    def test_non_config_crate_src_never_trips(self):
        # A flag literal added in a NON-config crate's src can never reach the knob
        # check — out of scope. No code_knobs needed: config_src_changes filters it.
        ok, undoc = g6.evaluate(
            ["crates/sparq-core/src/store.rs"],
            labels=[],
            base="main",
            doc_added=set(),
            doc_disk=set(),
        )
        self.assertTrue(ok)
        self.assertEqual(undoc, [])

    def test_ci_only_change_passes(self):
        # No config src in the diff at all → always passes (mirrors G2).
        ok, undoc = g6.evaluate(
            [".github/workflows/ci.yml", "research/notes.md"],
            labels=[],
            base="main",
            doc_added=set(),
            doc_disk=set(),
        )
        self.assertTrue(ok)
        self.assertEqual(undoc, [])

    def test_knob_token_extraction(self):
        # CODE-side: flags are extracted from DOUBLE-QUOTED literals (how Rust source
        # writes them) + env vars; --help and short flags are NOT knobs; a
        # backtick-wrapped / bare flag is NOT a code token (code never writes those).
        toks = g6.code_knob_tokens(
            '            "--max-results" => { SPARQ_MAX_RESULTS } "--help" "-h"'
        )
        self.assertIn("--max-results", toks)
        self.assertIn("SPARQ_MAX_RESULTS", toks)
        self.assertNotIn("--help", toks)
        self.assertNotIn("-h", toks)
        # knob_tokens is the back-compat alias for the code extractor.
        self.assertEqual(g6.knob_tokens('"--addr"'), {"--addr"})
        self.assertEqual(g6.code_knob_tokens("`--addr`"), set())  # not a code form

    def test_doc_extractor_recognizes_backtick_flags(self):
        # THE FIX: docs write a flag in markdown BACKTICKS (`--addr`), the dominant
        # convention — and also `--flag <ARG>` / `--flag*` / `--flag N`, bare in
        # prose, and double-quoted. The doc extractor recognises ALL of these (so a
        # code-defined double-quoted flag matches its backtick-documented form),
        # while a bare `--` dash fragment and short flags are NOT picked up.
        self.assertEqual(g6.doc_knob_tokens("set `--addr` to bind"), {"--addr"})
        self.assertEqual(
            g6.doc_knob_tokens("`--access-audit <file|stderr>` writes audit"),
            {"--access-audit"},
        )
        self.assertEqual(
            g6.doc_knob_tokens("`--max-subscriptions*` family, `--max-results N`"),
            {"--max-subscriptions", "--max-results"},
        )
        self.assertEqual(g6.doc_knob_tokens("the --reason flag enables"), {"--reason"})
        self.assertEqual(g6.doc_knob_tokens('use "--proof" here'), {"--proof"})
        self.assertEqual(g6.doc_knob_tokens("SPARQ_ADDR is the env"), {"SPARQ_ADDR"})
        self.assertEqual(g6.doc_knob_tokens("a `git -- pathspec` fence"), set())
        self.assertNotIn("--help", g6.doc_knob_tokens("`--help` prints usage"))

    def test_code_flag_documented_only_in_backticks_passes(self):
        # END-TO-END through BOTH real extractors: a flag defined in code as a
        # double-quoted literal and documented ONLY in markdown backticks must be
        # recognised as documented (the asymmetric-extractor bug: a quote-only doc
        # extractor saw 0/29 flags and false-positived on the compliant path).
        src = "crates/sparq-server/src/main.rs"
        code_added = g6.scan_added_knobs(['+            "--addr" => addr = next(),'])
        doc_disk = g6.doc_knob_tokens("Bind address: `--addr <HOST:PORT>` (default …).")
        self.assertEqual(code_added, {"--addr"})
        self.assertIn("--addr", doc_disk)  # the two forms map to the same token
        ok, undoc = g6.evaluate(
            [src],
            labels=[],
            base="main",
            code_knobs={src: code_added},
            doc_added=set(),
            doc_disk=doc_disk,
        )
        self.assertTrue(ok)  # backtick-documented flag PASSES
        self.assertEqual(undoc, [])

    def test_code_flag_not_documented_anywhere_fails(self):
        # Conversely, a flag in code that no doc surface mentions (in ANY form)
        # FAILS — the gate is not merely permissive after the fix.
        src = "crates/sparq-cli/src/main.rs"
        code_added = g6.scan_added_knobs(['+            "--never-documented" => x,'])
        doc_disk = g6.doc_knob_tokens("Docs that mention `--addr` and `--reason` only.")
        ok, undoc = g6.evaluate(
            [src],
            labels=[],
            base="main",
            code_knobs={src: code_added},
            doc_added=set(),
            doc_disk=doc_disk,
        )
        self.assertFalse(ok)
        self.assertEqual([k for k, _ in undoc], ["--never-documented"])

    def test_real_repo_backcatalogue_flags_are_documented(self):
        # Regression guard against the asymmetric extractor on the REAL tree: every
        # double-quoted flag literal under the config crates' src must be recognised
        # as documented by the doc extractor reading the actual READMEs/SKILL.md.
        # (Pre-fix this was 0/29; the gate false-positived on its own clean tree.)
        flag_re = g6._CODE_FLAG_RE
        code_flags: set[str] = set()
        for crate in ("sparq-cli", "sparq-server"):
            for rs in (REPO_ROOT / "crates" / crate / "src").rglob("*.rs"):
                for m in flag_re.findall(rs.read_text(encoding="utf-8", errors="ignore")):
                    code_flags.add(m)
        code_flags.discard("--help")
        documented = g6.documented_on_disk()
        missing = sorted(code_flags - documented)
        self.assertGreaterEqual(len(code_flags), 20, "expected the back-catalogue flags")
        self.assertEqual(missing, [], f"undocumented back-catalogue flags: {missing}")

    LWS_SRC = REPO_ROOT / "crates/sparq-lws-core/src"
    LWS_LIMITS = REPO_ROOT / "skills/solid-lws-server/references/limits-and-tuning.md"

    def test_every_solid_server_variable_is_documented(self):
        # The same back-catalogue rule for the environment variables of the Solid server.
        read = {
            m
            for rs in self.LWS_SRC.rglob("*.rs")
            for m in re.findall(
                r'"(SOLID_SERVER_[A-Z0-9_]*[A-Z0-9])"', rs.read_text(encoding="utf-8")
            )
        }
        missing = sorted(read - g6.documented_on_disk())
        self.assertGreaterEqual(len(read), 80, "expected the back-catalogue variables")
        self.assertEqual(missing, [], f"undocumented variables: {missing}")

    def test_documented_solid_server_defaults_match_the_code(self):
        # The reference states numbers, so a changed default must change it too.
        constants = {
            "MAX_CONCURRENCY": ("overload.rs", "DEFAULT_MAX_CONCURRENCY"),
            "REQUEST_TIMEOUT_SECS": ("overload.rs", "DEFAULT_REQUEST_TIMEOUT_SECS"),
            "MAX_BODY_BYTES": ("body_limit.rs", "DEFAULT_MAX_BODY_BYTES"),
            "RATE_LIMIT_PER_IP": ("rate_limit.rs", "DEFAULT_RATE_PER_IP"),
            "RATE_LIMIT_BURST": ("rate_limit.rs", "DEFAULT_BURST"),
            "MAX_CONNECTIONS": ("transport.rs", "DEFAULT_MAX_CONNECTIONS"),
            "MAX_CONNECTIONS_PER_IP": ("transport.rs", "DEFAULT_MAX_CONNECTIONS_PER_IP"),
            "HANDSHAKE_TIMEOUT_SECS": ("transport.rs", "DEFAULT_HANDSHAKE_TIMEOUT_SECS"),
            "HEADER_READ_TIMEOUT_SECS": ("transport.rs", "DEFAULT_HEADER_READ_TIMEOUT_SECS"),
            "KEEP_ALIVE_TIMEOUT_SECS": ("transport.rs", "DEFAULT_KEEP_ALIVE_TIMEOUT_SECS"),
            "IDLE_TIMEOUT_SECS": ("transport.rs", "DEFAULT_IDLE_TIMEOUT_SECS"),
            "MAX_REQUESTS_PER_CONN": ("transport.rs", "DEFAULT_MAX_REQUESTS_PER_CONN"),
            "H2_MAX_CONCURRENT_STREAMS": ("transport.rs", "DEFAULT_H2_MAX_CONCURRENT_STREAMS"),
            "TLS_SESSION_CACHE_SIZE": ("tls.rs", "DEFAULT_TLS_SESSION_CACHE_SIZE"),
            "TOKEN_CACHE_CAPACITY": ("auth_cache.rs", "DEFAULT_CACHE_CAPACITY"),
            "ACL_CACHE_CAPACITY": ("acl_cache.rs", "DEFAULT_ACL_CACHE_CAPACITY"),
            "BODY_CACHE_BYTES": ("store/body_cache.rs", "DEFAULT_BODY_CACHE_BYTES"),
        }
        rows = dict(
            re.findall(
                r"^\| `SOLID_SERVER_([A-Z0-9_]+)` \| `(\d+)`",
                self.LWS_LIMITS.read_text(encoding="utf-8"),
                re.M,
            )
        )
        # Two rows have no constant: the proxy count and the key lifetime are literals in the code.
        self.assertEqual(set(rows) - set(constants), {"TRUSTED_PROXY", "JWKS_CACHE_TTL_SECS"})
        for name, (source, constant) in constants.items():
            with self.subTest(name):
                value = re.search(
                    rf"\bconst {constant}: \w+ = ([\d_. *]+);",
                    (self.LWS_SRC / source).read_text(encoding="utf-8"),
                )
                product = 1
                for factor in value.group(1).replace("_", "").split("*"):
                    product *= float(factor)
                self.assertEqual(int(rows[name]), product)

    def test_env_token_is_a_whole_variable(self):
        # A name that ends in `_` is a prefix in a comment or a `strip_prefix`, not a setting.
        for extract in (g6.code_knob_tokens, g6.doc_knob_tokens):
            self.assertEqual(extract("SOLID_SERVER_CRYPT_* or SPARQ_X_"), set())
            self.assertEqual(
                extract("`SOLID_SERVER_BIND` and SPARQ_ADDR"),
                {"SOLID_SERVER_BIND", "SPARQ_ADDR"},
            )

    def test_new_solid_server_variable_needs_docs(self):
        path = "crates/sparq-lws-core/src/transport.rs"
        for documented in (set(), {"SOLID_SERVER_NEW"}):
            ok, _ = g6.evaluate(
                [path],
                labels=[],
                base="main",
                code_knobs={path: g6.scan_added_knobs(['+const X: &str = "SOLID_SERVER_NEW";'])},
                doc_added=documented,
                doc_disk=set(),
            )
            self.assertEqual(ok, bool(documented))

    def test_a_reference_of_a_skill_is_a_docs_surface(self):
        added = {
            "skills/solid-lws-server/references/limits-and-tuning.md": True,
            "skills/solid-lws-server/SKILL.md": True,
            "crates/sparq-lws-core/README.md": True,
            "crates/sparq-core/README.md": False,
            "research/references/a.md": False,
        }
        original = g6.git_added_knobs
        g6.git_added_knobs = lambda path, _base, _extractor: {path}
        try:
            found = g6.git_doc_added_knobs(list(added), "main")
        finally:
            g6.git_added_knobs = original
        self.assertEqual(found, {path for path, counts in added.items() if counts})

    def test_scan_added_knobs_net_diff(self):
        # A pure relocation (same flag removed once + added once) cancels; a
        # genuinely new flag is reported; a removed-only flag is not "added".
        diff = [
            "--- a/crates/sparq-server/src/main.rs",
            "+++ b/crates/sparq-server/src/main.rs",
            '+            "--relocated" => foo,',
            '-            "--relocated" => foo,',
            '+            "--brand-new" => bar,',
            '-            "--deleted" => baz,',
        ]
        added = g6.scan_added_knobs(diff)
        self.assertEqual(added, {"--brand-new"})

    def test_comment_mentioning_existing_flag_is_inert(self):
        # A doc-comment that merely names an existing flag adds the token, but the
        # token is already documented on disk → not undocumented. (Models the very
        # common "//! --audit-log does X" comment edit.)
        path = self.SERVER_MAIN
        ok, undoc = g6.evaluate(
            [path],
            labels=[],
            base="main",
            code_knobs={path: g6.scan_added_knobs(['+    // see --audit-log flag'])},
            doc_added=set(),
            doc_disk={"--audit-log"},
        )
        self.assertTrue(ok)
        self.assertEqual(undoc, [])


# --------------------------------------------------------------------------- #
# main() smoke (hermetic, via --changed-files + --dry-run; no git/network)
# --------------------------------------------------------------------------- #
class MainSmokeTest(unittest.TestCase):
    def test_g1_main_dry_run_reports_violation_but_exits_zero(self):
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            f = _write(tmp, "diff.txt", _statused(["crates/sparq-zzznew/Cargo.toml"]))
            rc = g1.main(["--dry-run", "--changed-files", f])
            self.assertEqual(rc, 0)  # dry-run never fails

    def test_g2_main_dry_run_on_clean_diff_passes(self):
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            f = _write(tmp, "diff.txt", ["research/foo.md"])
            rc = g2.main(["--dry-run", "--changed-files", f])
            self.assertEqual(rc, 0)

    def test_g6_main_dry_run_on_clean_diff_passes(self):
        # No config-surface src in the diff → no knob check → PASS (exit 0).
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            f = _write(tmp, "diff.txt", _statused([], ["research/foo.md"]))
            rc = g6.main(["--dry-run", "--changed-files", f])
            self.assertEqual(rc, 0)


coverage = _load("coverage_gate", "coverage-gate.py")
mutants = _load("mutants_gate", "mutants-gate.py")
presence = _load("coverage_presence", "coverage-presence.py")
unsafe = _load("unsafe_gate", "unsafe-gate.py")
evidence = _load("paper_evidence", "verify-paper-evidence.py")
perf_gate = _load("perf_gate", "perf-gate.py")
ratchet = coverage.ratchet


class WasmFeaturesTest(unittest.TestCase):
    def test_required_feature(self):
        wasm = _load("check_wasm_features", "check-wasm-features.py")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "tiny module.wasm"
            for entry, result in ((b"+\x07simd128", 0), (b"=\x07simd128", 0),
                                  (b"-\x07simd128", 1), (b"+\x08simd128", 1),
                                  (b"+\x07simd128x", 1)):
                with self.subTest(entry):
                    section = b"\x0ftarget_features\x01" + entry
                    path.write_bytes(b"\0asm\x01\0\0\0\0" + bytes([len(section)]) + section)
                    self.assertEqual(wasm.main([str(path), "--require", "simd128"]), result)

    def test_u32_lengths(self):
        wasm = _load("check_wasm_features", "check-wasm-features.py")
        self.assertEqual(wasm.read_uleb128(b"\xff\xff\xff\xff\x0f", 0), (2**32 - 1, 5))
        for value in (b"\x80\x80\x80\x80\x10", b"\x80\x80\x80\x80\x80\0"):
            with self.subTest(value), self.assertRaises(ValueError):
                wasm.read_uleb128(value, 0)

    def test_truncated_custom_section(self):
        wasm = _load("check_wasm_features", "check-wasm-features.py")
        header = b"\0asm\x01\0\0\0"
        valid = b"\0\x1a\x0ftarget_features\x01+\x07simd128"
        for sections in (b"\0\x02\x05x" + valid, valid + b"\0\x03x"):
            with self.subTest(sections), self.assertRaises(ValueError):
                wasm.find_target_features(header + sections)


class DynamicDispatchTest(unittest.TestCase):
    def test_allow_requires_a_real_comment(self):
        gate = _load("check_no_dyn_dispatch", "check-no-dyn-dispatch.py")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "hot.rs"
            path.write_text('let f: &dyn T; /* // perf-neutrality-allow: cold */\n'
                            'let f: &dyn T; // perf-neutrality-allow:\n')
            hits, _ = gate.scan_file(str(path))
            self.assertEqual(len(hits), 2)
            self.assertIn("reason required", hits[1][1])

    def test_comments_and_exceptions(self):
        gate = _load("check_no_dyn_dispatch", "check-no-dyn-dispatch.py")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "hot.rs"
            path.write_text(
                '/* outer /* inner */ &dyn Comment */\n'
                'let url = "https://example.org"; let f: &dyn Fn();\n'
                'let s = r#"/*"#; let f: Box<dyn Fn()>;\n'
                'let f: Arc<dyn Trait>;\n'
                'let f: &dyn Trait; // perf-neutrality-allow: cold setup\n'
                'let f: &dyn Trait; // perf-neutrality-allow:   \n'
                'let s = "// perf-neutrality-allow: cold"; let f: &dyn Trait;\n'
                'fn generic<T: Trait>() {} // dyn Trait\n'
            )
            hits, errors = gate.scan_file(str(path))
            self.assertFalse(errors)
            self.assertEqual([n for n, _, _ in hits], [2, 3, 4, 6, 7])
            self.assertIn("reason required", hits[3][1])


class PaperEvidenceTest(unittest.TestCase):
    """Run the actual check and output modes against a private set of sources."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.input = self.root / "input.json"
        self.output = self.root / "generated/evidence.json"
        self.allow = self.root / "allow.json"
        self.allow.write_text('{"keys": [], "seed_count": 0}')

    def resolve(self, records, error=None):
        original = json.dumps({"records": records})
        self.input.write_text(original)
        args = [evidence.__file__, "--strict", "--root", str(self.root), "--evidence", str(self.input),
                "--allowlist", str(self.allow)]
        previous = self.output.read_text() if self.output.exists() else None
        for writing in (False, True):
            argv = args + (["--output", str(self.output)] if writing else [])
            with patch.object(sys, "argv", argv):
                code, diagnostic = ratchet.capture(evidence.main)
            self.assertEqual(code, int(error is not None), diagnostic)
            if error:
                self.assertIn(error, diagnostic)
            if error or not writing:
                self.assertEqual(self.output.read_text() if self.output.exists() else None, previous)
        self.assertEqual(self.input.read_text(), original)
        if not error:
            resolved = json.loads(self.output.read_text())["records"]
            return {k: r["value"] for k, r in resolved.items()}

    def test_live_sources_update_while_frozen_results_require_agreement(self):
        source = self.root / "report.json"
        record = {"environment": "canonical", "source": "report.json floor",
                  "binding": {"kind": "json-pointer", "file": "report.json", "pointer": "/floor"}}
        records = {"live": record, "measured": {"source": "pilot", "environment": "indicative", "value": 0}}
        source.write_text('{"floor": 51}')
        self.assertEqual(self.resolve(records), {"live": 51, "measured": 0})
        source.write_text('{"floor": 53}')
        self.assertEqual(self.resolve(records), {"live": 53, "measured": 0})
        record["value"] = 53
        self.resolve(records, "remove value")
        record["frozen"] = True
        self.assertEqual(self.resolve(records), {"live": 53, "measured": 0})
        source.write_text('{"floor": 59}')
        self.resolve(records, "DRIFT")
        source.unlink()
        self.resolve(records, "source missing")
        del record["value"]
        self.resolve(records, "needs a value")

    def test_malformed_records_never_publish_even_when_other_records_resolve(self):
        valid = {"source": "pilot", "environment": "indicative", "value": 0}
        for change, reason in [
            ({"environment": "unknown"}, "environment must be"),
            ({"source": " "}, "missing source"),
            ({"value": None}, "needs a value"),
            ({"frozen": "true"}, "frozen must be a boolean"),
            ({"binding": None}, "binding must be an object"),
        ]:
            with self.subTest(change=change):
                self.resolve({"valid": valid, "broken": valid | change}, reason)

    def test_rust_declaration_cannot_pick_up_another_functions_assertion(self):
        source = self.root / "lib.rs"
        record = {"environment": "canonical", "source": "lib.rs limit",
                  "binding": {"kind": "rust-anchor", "file": "lib.rs",
                              "anchor": "limit", "match": "limit >= {value}"}}
        source.write_text("trait T { fn limit(); fn other() { assert!(limit >= 12); } }")
        self.resolve({"threshold": record}, "item has no body")
        source.write_text("fn limit(input: [u8; 7]) { assert!(limit >= 13); }")
        self.assertEqual(self.resolve({"threshold": record}), {"threshold": 13})

    def test_scoreboard_excludes_extensions_and_counts_zero_floor_suites(self):
        source = self.root / "scoreboard.json"
        rows = [{"label": "A", "is_extension": False, "ratchet_floor": 37},
                {"label": "B", "is_extension": True, "ratchet_floor": 101},
                {"label": "C", "is_extension": False, "ratchet_floor": 0}]
        records = {m: {"environment": "canonical", "source": "scoreboard.json",
                       "binding": {"kind": "scoreboard", "file": "scoreboard.json", "metric": m}}
                   for m in ("suite-count", "floor-sum")}
        source.write_text(json.dumps({"suites": rows}))
        self.assertEqual(self.resolve(records), {"suite-count": 2, "floor-sum": 37})
        rows[2]["ratchet_floor"] = 5
        source.write_text(json.dumps({"suites": rows}))
        self.assertEqual(self.resolve(records), {"suite-count": 2, "floor-sum": 42})
        source.write_text(json.dumps({"suites": rows + rows[:1]}))
        self.resolve(records, "duplicate scoreboard suite")
        for change in ({"is_extension": 0}, {"ratchet_floor": True}, {"ratchet_floor": -1}):
            source.write_text(json.dumps({"suites": [rows[0] | change, *rows[1:]]}))
            self.resolve(records, "invalid is_extension or ratchet_floor")

    def test_register_counts_resolve_paths_and_reject_duplicates(self):
        source = self.root / "register.md"
        rows = ("### `sparq-a`\n\nSite | Kind\n---|---\n`src/lib.rs read fn` | unsafe fn\n"
                "`crates/sparq-b/src/lib.rs next fn` | unsafe fn\n")
        records = {m: {"environment": "canonical", "source": "register.md",
                       "binding": {"kind": "unsafe-register", "file": "register.md", "metric": m}}
                   for m in ("sites", "crates")}
        records["a"] = {"environment": "canonical", "source": "register.md sparq-a",
                        "binding": {**records["sites"]["binding"], "crate": "sparq-a"}}
        source.write_text(rows)
        self.assertEqual(self.resolve(records), {"sites": 2, "crates": 2, "a": 1})
        source.write_text(rows + "`src/lib.rs write fn` | unsafe fn\n")
        self.assertEqual(self.resolve(records), {"sites": 3, "crates": 2, "a": 2})
        source.write_text(rows + "`crates/sparq-a/src/lib.rs read fn` | unsafe fn\n")
        self.resolve(records, "duplicate register rows")
        source.write_text(rows.replace("src/lib.rs read", "../../src/lib.rs read"))
        self.resolve(records, "invalid crate path")

    def test_doc_anchor_tracks_the_number_and_rejects_even_identical_matches(self):
        source = self.root / "counts.md"
        records = {"docs": {"environment": "canonical", "source": "counts.md",
                            "binding": {"kind": "doc-anchor", "file": "counts.md",
                                        "quote": "Found **{value}** documents"}}}
        for n in (7, 11):
            source.write_text(f"Found **{n}** documents")
            self.assertEqual(self.resolve(records), {"docs": n})
        source.write_text("Found **11** documents\n" * 2)
        self.resolve(records, "matches 2 times")
        records["docs"]["binding"]["quote"] = "Found 11"
        source.write_text("Found 110 documents")
        self.resolve(records, "only part of a number")
        records["docs"]["binding"]["quote"] = "Delta: {value}"
        source.write_text("Delta: -3.5")
        self.assertEqual(self.resolve(records), {"docs": -3.5})


class RatchetGateTest(unittest.TestCase):
    """Exercise the adapters with private baselines and synthetic measurements."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.crate = self.root / "crates" / "sample"
        self.crate.mkdir(parents=True)
        (self.crate / "Cargo.toml").touch()
        self.source = self.crate / "lib.rs"
        self.base = str(self.root / "baseline.json")
        # Even a gate that ignores its explicit path and bypasses the shared
        # writer must only be able to replace a fixture.
        self.default = self.root / "default.json"
        for gate, name in [(coverage, "DEFAULT_FLOOR"), (mutants, "DEFAULT_BASELINE"),
                           (presence, "DEFAULT"), (unsafe, "DEFAULT_REGISTER"),
                           (perf_gate, "DEFAULT_BASELINE")]:
            self.enterContext(patch.object(gate, name, str(self.default)))
        # These fixtures never need git, the alarm probe or a re-measure command.
        self.enterContext(patch("subprocess.run", side_effect=AssertionError("unexpected subprocess")))

    def run_cli(self, gate, *args, expected=0):
        argv = [gate.__file__, *args]
        real_write = ratchet.write

        def checked_write(path, *args, **kwargs):
            self.assertEqual(path, self.base, "unexpected baseline destination")
            real_write(path, *args, **kwargs)

        # A local copy of the writer could pass the byte checks and drift later.
        with (patch.object(sys, "argv", argv),
              patch.object(ratchet, "write", side_effect=checked_write) as write):
            if gate in (unsafe, perf_gate):
                code, output = ratchet.capture(gate.main, argv)
            else:
                code, output = ratchet.capture(gate.main)
        self.assertEqual(code, expected, output)
        if code == 0 and ("--seed" in args or "--update-baseline" in args):
            self.assertEqual(write.call_count, 1)
        else:
            write.assert_not_called()
        return output

    def test_unexpected_seed_destination_is_rejected_before_writing(self):
        self.default.write_bytes(b'{"crates":{}}')
        with patch.object(presence, "scan", return_value={}):
            with self.assertRaisesRegex(AssertionError, "unexpected baseline destination"):
                self.run_cli(presence, "--seed")
        self.assertEqual(self.default.read_bytes(), b'{"crates":{}}')

    def test_presence_seed_and_loss_of_integration_directory_or_crate(self):
        # Scan relative to the fixture, even if TMPDIR is under a target/ directory.
        with chdir(self.root), patch.object(presence, "CRATES_DIR", "crates"):
            self.source.write_text("#[test]\n#[tokio::test]\n#[rstest]\n"
                                   '#[tokio::test(flavor = "multi_thread")]\n')
            (self.crate / "tests").mkdir()
            args = ("--file", self.base)
            self.run_cli(presence, "--seed", *args)
            self.assertEqual(json.loads(Path(self.base).read_text())["crates"]["sample"],
                             {"min_tests": 4, "had_integration_dir": True})
            self.source.write_text("#[test]\n")
            self.run_cli(presence, "--seed", *args)
            output = self.run_cli(presence, "--check", *args, expected=1)
            self.assertEqual(output, "  - sample: 1 tests < floor 4 (tests removed?)\n"
                             "::error::test-presence gate: a crate regressed. Put the tests back or, "
                             "if they went for a reason, edit that crate's row in "
                             "bench/coverage-presence.json and give the reason in its note\n"
                             "\npresence gate: 0 ok / 1 fail\n")
            self.run_cli(presence, "--seed", "--allow-lower", *args)
            self.run_cli(presence, "--check", *args)
            (self.crate / "tests").rmdir()
            self.assertIn("lost its tests/ integration dir",
                          self.run_cli(presence, "--check", *args, expected=1))
            Path(self.base).write_text('{"crates":{}}')
            self.assertIn("no test-presence floor for sample",
                          self.run_cli(presence, "--check", *args, expected=1))
            self.run_cli(presence, "--seed", *args)
            (self.crate / "Cargo.toml").unlink()
            self.assertIn("crate DISAPPEARED", self.run_cli(presence, "--check", *args, expected=1))

    def test_presence_counts_only_live_attributes(self):
        self.source.write_text('// #[test]\n/* #[test] /* #[rstest] */ */\n'
                               'const S: &str = r#"\n#[tokio::test]\n"#;\n')
        self.assertEqual(presence.count_tests(self.crate), 0)
        self.source.write_text('# [ tokio :: test ]\n#[test]\n')
        self.assertEqual(presence.count_tests(self.crate), 2)

    def test_presence_ignores_only_nested_targets(self):
        crate = self.root / "target/project/crates/example"
        (crate / "target").mkdir(parents=True)
        for directory in (crate, crate / "target"):
            (directory / "lib.rs").write_text("#[test]\n")
        self.assertEqual(presence.count_tests(crate), 1)

    def test_presence_propagates_source_read_errors(self):
        self.source.touch()
        with patch("builtins.open", side_effect=OSError("cannot read source")):
            with self.assertRaisesRegex(OSError, "cannot read source"):
                presence.count_tests(self.crate)

    def test_missing_source_tree_is_an_input_error(self):
        missing = self.root / "missing"
        with self.assertRaises(FileNotFoundError):
            presence.count_tests(missing)

    def test_missing_unsafe_tree_is_an_input_error(self):
        with patch.object(unsafe, "SCAN_ROOT", str(self.root / "missing")):
            self.default.write_text("")
            self.assertIn("cannot scan", self.run_cli(unsafe, "--check", expected=2))

    def test_reseed_keeps_integration_requirement(self):
        with patch.object(presence, "CRATES_DIR", str(self.crate.parent)):
            (self.crate / "tests").mkdir()
            self.run_cli(presence, "--seed", "--file", self.base)
            (self.crate / "tests").rmdir()
            self.run_cli(presence, "--seed", "--file", self.base)
            self.assertIn("lost its tests/", self.run_cli(
                presence, "--check", "--file", self.base, expected=1))

    def test_presence_reseed_writes_and_enforces_measured_integer_counts(self):
        with chdir(self.root), patch.object(presence, "CRATES_DIR", "crates"):
            for previous in ("1.0", "NaN"):
                with self.subTest(previous=previous):
                    self.source.write_text("#[test]\n")
                    Path(self.base).write_text('{"crates":{"sample":{"min_tests":%s}}}' % previous)
                    self.run_cli(presence, "--seed", "--file", self.base)
                    count = json.loads(Path(self.base).read_text())["crates"]["sample"]["min_tests"]
                    self.assertIs(type(count), int)
                    self.assertEqual(count, 1)
                    self.source.write_text("")
                    output = self.run_cli(presence, "--check", "--file", self.base, expected=1)
                    self.assertIn("0 tests < floor 1", output)
            Path(self.base).write_text('{"crates":{"sample":{"min_tests":null}}}')
            with self.assertRaises(TypeError):
                presence.seed(self.base, allow_lower=False)

    def test_unsafe_register_is_the_ceiling_in_both_directions(self):
        table = "| Site | Kind |\n|---|---|\n"
        row = "| `crates/sample/lib.rs first fn` | unsafe fn |\n"
        with patch.multiple(unsafe, REPO_ROOT=str(self.root), SCAN_ROOT=str(self.crate.parent)):
            self.default.write_text(table)
            self.source.write_text("// unsafe {}\n")
            self.assertIn("register total = 0, live total = 0", self.run_cli(unsafe, "--check"))
            self.source.write_text("unsafe fn first() {}\n")
            self.assertIn("no register row", self.run_cli(unsafe, "--check", expected=1))
            self.default.write_text(table + row)
            self.assertIn("register total = 1, live total = 1", self.run_cli(unsafe, "--check"))
            self.source.write_text("unsafe fn second() {}\n")
            output = self.run_cli(unsafe, "--check", expected=1)
            self.assertIn("::error::unsafe-register: 2 mismatch", output)
            self.assertIn("no live unsafe site crates/sample/lib.rs first fn", output)
            self.assertIn("no register row: crates/sample/lib.rs second fn", output)
            self.source.write_text("")
            output = self.run_cli(unsafe, "--check", expected=1)
            self.assertRegex(output, r"sample\s+1\s+0\n")
            self.assertIn("register total = 1, live total = 0", output)
            self.assertEqual(self.default.read_text(), table + row)

    def test_register_accepts_site_from_path_with_spaces(self):
        table = "Site | Kind\n---|---\n`crates/sample/a b.rs first fn` | unsafe fn\n"
        with patch.multiple(unsafe, REPO_ROOT=str(self.root), SCAN_ROOT=str(self.crate.parent)):
            self.default.write_text(table)
            (self.crate / "a b.rs").write_text("unsafe fn first() {}\n")
            self.assertIn("register total = 1, live total = 1", self.run_cli(unsafe, "--check"))

    def test_partial_run_still_reads_every_bound(self):
        Path(self.base).write_text('{"crates":{"absent":{}}}')
        summary = self.root / "summary.json"
        summary.write_text('{"crates":{}}')
        with self.assertRaisesRegex(KeyError, "floor"):
            coverage.check(summary, self.base, require_all=False)
        with self.assertRaisesRegex(KeyError, "ceiling"):
            mutants.check([], self.base, require_all=False)

    def test_coverage_tiers_and_dropped_base_row(self):
        summary = self.root / "summary.json"
        summary.write_text(json.dumps({"tier": "nightly", "crates": {"sparq-core": {
            "measured": True, "lines_pct": 84.9, "features": ["conformance-merge"]}}}))
        original = {"crates": {"sparq-core": {"floor": 80, "nightly_floor": 85}, "other": 0}}
        Path(self.base).write_text(json.dumps(original))
        args = ("--floor", self.base)
        self.run_cli(coverage, "--seed", *args, str(summary))
        entry = json.loads(Path(self.base).read_text())["crates"]["sparq-core"]
        self.assertEqual((entry["floor"], entry["nightly_floor"]), (80, 85))
        self.assertIn("84.90% < floor 85", self.run_cli(coverage, "--check", *args,
                                                       str(summary), expected=1))
        # A partial summary keeps the rows it did not measure. Drop 'other' by hand; only the
        # second seed lowers the nightly floor.
        seeded = json.loads(Path(self.base).read_text())
        self.assertEqual(seeded["crates"].pop("other"), 0)
        Path(self.base).write_text(json.dumps(seeded))
        first = self.root / "first.json"
        first.write_bytes(Path(self.base).read_bytes())
        self.run_cli(coverage, "--seed", "--allow-lower", *args, str(summary))
        self.run_cli(coverage, "--check", *args, str(summary))
        old = self.root / "old.json"
        old.write_text(json.dumps(original))
        dropped = "DROPPED  other"
        lowered = "LOWERED  sparq-core.nightly_floor floor 85 -> 82"
        for before, after, diagnostics in [
            (old, first, [dropped]),
            (first, self.base, [lowered]),
            (old, self.base, [dropped, lowered]),
            (first, first, []),
        ]:
            with self.subTest(diagnostics=diagnostics):
                output = self.run_cli(coverage, "--check-monotonic", "--base-file", str(before),
                                      "--floor", str(after), expected=1 if diagnostics else 0)
                for message in (dropped, lowered):
                    self.assertEqual(message in output, message in diagnostics, output)

    def test_coverage_seed_preserves_bare_bound(self):
        summary = self.root / "summary.json"
        summary.write_text('{"crates":{"x":{"measured":true,"lines_pct":50}}}')
        Path(self.base).write_text('{"crates":{"x":80}}')
        self.run_cli(coverage, "--seed", "--floor", self.base, str(summary))
        self.assertEqual(ratchet.load(self.base)["crates"]["x"], {"floor": 80})

    def test_invalid_percentage_cannot_meet_a_floor(self):
        summary = self.root / "summary.json"
        Path(self.base).write_text('{"crates":{"x":80}}')
        for value in ("NaN", "Infinity", "101"):
            with self.subTest(value=value):
                summary.write_text('{"crates":{"x":{"measured":true,"lines_pct":%s}}}' % value)
                output = self.run_cli(coverage, "--check", "--floor", self.base, str(summary),
                                      expected=1)
                self.assertIn("x: invalid lines_pct", output)

    def test_coverage_comparison_uses_floor_checkout(self):
        with patch("subprocess.run") as run:
            run.return_value.stdout = '{"crates":{"x":80}}'
            run.return_value.returncode = 0
            self.assertEqual(coverage._base_floors_from_git("HEAD", self.base), {"x": 80})
            self.assertEqual(Path(run.call_args.kwargs["cwd"]), self.root)
            self.assertEqual(run.call_args.args[0][-1], "HEAD:./baseline.json")

    def test_mutant_partial_run_carries_unmeasured_ceilings(self):
        # Supply the nearest shard identity so no ancestor can provide one.
        shard = self.root / "sample-shard-1-1"
        shard.mkdir()
        outcomes = shard / "outcomes.json"
        outcomes.write_text('{"missed": 2, "caught": 0, "timeout": 0, "unviable": 0}')
        (shard / "mutants.json").write_text("[{}, {}]")
        Path(self.base).write_text('{"crates": {"other": 0, "sample": {"ceiling": 1}}}')
        args = ("--baseline", self.base, str(outcomes))
        self.run_cli(mutants, "--seed", *args)
        self.assertIn("surviving   2 >  ceiling 1", self.run_cli(mutants, "--check", *args, expected=1))
        self.run_cli(mutants, "--seed", "--allow-higher", *args)
        self.assertIn("surviving   2 <= ceiling 4", self.run_cli(mutants, "--check", *args))
        output = self.run_cli(mutants, "--check", "--require-all", *args, expected=1)
        self.assertIn("::error::1 baseline crate(s) absent from this run (--require-all): other\n", output)

    @patch.dict(os.environ, PERF_GATE_ALLOW="")
    def test_perf_keeps_skipped_metrics_and_comment_on_update(self):
        Path(self.base).write_text('{"_comment": ["keep"], "metrics": '
                                   '{"sample": {"floor": 5}, "absent": {"floor": 7}}}')
        current = self.root / "current.json"
        current.write_text('[{"name":"sample","value":6}]')
        output = self.run_cli(perf_gate, str(current), self.base, expected=2)
        self.assertIn("absent: SKIP (not in current run)", output)
        self.assertIn("perf-gate: HARD FAIL", output)
        self.assertNotIn("::error::", output)
        current.write_text('[{"name":"sample","value":4}]')
        args = ("--update-baseline", str(current), self.base)
        self.run_cli(perf_gate, *args)
        doc = json.loads(Path(self.base).read_text())
        self.assertEqual(doc["_comment"], ["keep"])
        self.assertEqual(doc["metrics"]["absent"]["floor"], 7)
        self.assertEqual(doc["metrics"]["sample"]["floor"], 4)
        self.run_cli(perf_gate, *args, expected=3)


# --------------------------------------------------------------------------- #
# comp_store_bytes_per_triple ratchet enforcement (sq-7d3dj.32.2.5)
# --------------------------------------------------------------------------- #
class PerfInputsTest(unittest.TestCase):
    name = "parse_ns_per_byte"

    def test_incompatible_units(self):
        for name, unit in (("wasm_bundle_bytes", "KiB"), ("store_bytes_per_triple", "bits"),
                           ("op_allocs_total", "bytes"), ("introspect_build_allocs", "bytes")):
            self.check_invalid({"metrics": {name: {"floor": 3000}}},
                               [{"name": name, "value": 2000, "unit": unit}])

    def test_bad_readings_do_not_pass_or_set_floors(self):
        row = {"name": "wasm_bundle_bytes", "value": 10}
        cfg = {"metrics": {row["name"]: {"floor": 11}}}
        for rows in ([dict(row, value=v)] for v in (True, -1, "10", None, float("nan"),
                                                    float("inf"), 0)):
            self.check_invalid(cfg, rows)
        self.check_invalid(cfg, [dict(row, value=25), row])
        self.check_invalid({"metrics": {row["name"]: {"floor": float("nan")}}}, [row])
        self.check_invalid({"metrics": {row["name"]: {"floor": 1, "threshold": float("inf")}}}, [row])

    def check_invalid(self, cfg, rows):
        with ratchet.fixtures(cfg, rows) as (base, cur):
            original = Path(base).read_bytes()
            for flags in ([], ["--update-baseline"]):
                with self.subTest(cfg=cfg, rows=rows, flags=flags):
                    code, _ = ratchet.capture(perf_gate.main, ["gate", *flags, cur, base])
                    self.assertEqual(code, 1)
                    self.assertEqual(Path(base).read_bytes(), original)

    def test_empty_gate(self):
        with ratchet.fixtures({"metrics": {}}, []) as (base, cur):
            self.assertEqual(ratchet.capture(perf_gate.main, ["gate", cur, base])[0], 1)

    def test_bad_retry_does_not_clear_warning(self):
        row = {"name": self.name, "value": 1, "unit": "ns/byte"}
        for rows in ([row, row], [dict(row, unit="ms")], [dict(row, name=[])],
                     *[[dict(row, value=v)] for v in (True, -2, 0, 10**400, float("nan"))]):
            with self.subTest(rows=rows):
                self.assertEqual(perf_gate._parse_remeasure_stdout(json.dumps(rows), {self.name}), {})

    def test_recent_window_by_date(self):
        with tempfile.TemporaryDirectory() as d:
            history = Path(d) / "runs.js"
            points = [{"date": n, "benches": [{"name": self.name, "value": n}]}
                      for n in (3, 2, 1)]
            history.write_text(json.dumps({"entries": {"sparq engine": points}}))
            self.assertEqual(perf_gate.load_series_metric(history, self.name, 2), [2, 3])
            points[0]["benches"] *= 2
            history.write_text(json.dumps({"entries": {"sparq engine": points}}))
            with self.assertRaises(ValueError):
                perf_gate.load_series_metric(history, self.name, 2)

    def test_recent_data_without_positional_baseline(self):
        cfg = {"metrics": {self.name: {"floor": 10, "mode": "noise"}}}
        with ratchet.fixtures(cfg, [{"name": self.name, "value": 1}]) as (base, cur), \
                patch.object(perf_gate, "DEFAULT_BASELINE", base), chdir(Path(base).parent), \
                patch.dict(os.environ, PERF_GATE_ALLOW=""):
            history = Path("previous runs.js")
            points = [{"date": n, "benches": [{"name": self.name, "value": n}]}
                      for n in range(7, 0, -1)]
            history.write_text(json.dumps({"entries": {"sparq engine": points}}))
            code, _ = ratchet.capture(perf_gate.main,
                                      ["gate", "--update-baseline", cur, "--recent-data", str(history)])
            self.assertEqual(code, 0)
            self.assertEqual(ratchet.load(base)["metrics"][self.name]["floor"], 4.5)
            self.assertFalse(Path("--recent-data").exists())

    def test_bad_recent_data_cannot_lower_floor(self):
        cfg = {"metrics": {self.name: {"floor": 10, "mode": "noise"}}}
        with ratchet.fixtures(cfg, [{"name": self.name, "value": 1}]) as (base, cur):
            code, _ = ratchet.capture(perf_gate.main, ["gate", "--update-baseline", cur, base,
                                                      "--recent", self.name + "=-2,-1,1"])
            self.assertEqual(code, 1)
            self.assertEqual(ratchet.load(base), cfg)


class CompStoreRatchetTest(unittest.TestCase):
    """Mutation tests for the comp_store_bytes_per_triple ratchet.

    (sq-7d3dj.32.2.5) The compressed-profile B/triple floor must:
      1. HARD-FAIL (exit 2) when the measured value exceeds floor*(1+0.02).
      2. PASS (exit 0) when the measured value equals or is below the floor
         (including a genuine improvement that triggers the auto-ratchet-down).
    These use perf-gate.py's pure evaluate() / main() entry points so they are
    hermetic (no ci-bench.sh build needed, no network) — exactly the same
    pattern as the perf-gate self-test in scripts/perf-gate.py --self-test.
    """

    FLOOR = 56       # the seeded floor (B/triple, SPQCPRM2 V2 post-#1824)
    METRIC = "comp_store_bytes_per_triple"

    def _baseline(self, floor=None):
        f = self.FLOOR if floor is None else floor
        return {
            self.METRIC: {
                "floor": float(f),
                "threshold": 0.02,
                "mode": "auto",
            }
        }

    def test_regression_above_band_hard_fails(self):
        # MUTATION: inject a value ABOVE floor*(1+0.02) — simulates a compressed-
        # store regression where into_compressed() now uses more bytes per triple.
        # The gate must exit 2 (HARD FAIL) — the regression cannot drift undetected.
        regressed_value = self.FLOOR * 1.05  # +5%, clearly above the 2% band
        regressions, _ = perf_gate.evaluate(
            {self.METRIC: regressed_value}, self._baseline()
        )
        self.assertEqual(
            [r[0] for r in regressions],
            [self.METRIC],
            f"a regression of +5% above the floor must be caught; got regressions={regressions}",
        )

    def test_within_band_passes(self):
        # A within-band reading (at the floor itself, or at floor+1%) must PASS.
        for cur in (self.FLOOR, self.FLOOR * 1.01):
            regressions, _ = perf_gate.evaluate(
                {self.METRIC: cur}, self._baseline()
            )
            self.assertEqual(
                regressions,
                [],
                f"a within-band value ({cur:g}) must pass; got regressions={regressions}",
            )

    def test_genuine_improvement_passes_and_ratchets_down(self):
        # A value BELOW the floor is an improvement: gate passes, and
        # update_baseline should lower the floor to the new best-ever value.
        improved = self.FLOOR - 5  # e.g. 51 B/triple after a format optimisation
        regressions, _ = perf_gate.evaluate(
            {self.METRIC: improved}, self._baseline()
        )
        self.assertEqual(
            regressions, [], "an improved value must pass the gate"
        )
        new_bl, changes = perf_gate.update_baseline(
            {self.METRIC: improved}, self._baseline()
        )
        self.assertEqual(
            new_bl[self.METRIC]["floor"],
            improved,
            "the floor must ratchet DOWN to the genuine improvement",
        )
        self.assertTrue(
            any("auto-ratchet" in c[3] for c in changes),
            f"auto-ratchet-down change expected; got {changes}",
        )

    def test_boundary_exactly_at_plus_two_percent_passes(self):
        # Exactly at floor*(1+0.02) is boundary-inclusive (not strictly greater).
        boundary = self.FLOOR * 1.02
        regressions, _ = perf_gate.evaluate(
            {self.METRIC: boundary}, self._baseline()
        )
        self.assertEqual(
            regressions,
            [],
            f"a value exactly at the +2% boundary ({boundary:g}) must pass (inclusive)",
        )

    def test_one_byte_above_band_fails(self):
        # Even one integer unit above the boundary must trip the ratchet.
        just_over = self.FLOOR * 1.02 + 1  # 58.12 + 1 = 59.12 → FAIL
        regressions, _ = perf_gate.evaluate(
            {self.METRIC: just_over}, self._baseline()
        )
        self.assertEqual(
            [r[0] for r in regressions],
            [self.METRIC],
            f"a value just above the +2% band ({just_over:g}) must hard-fail",
        )


if __name__ == "__main__":
    unittest.main(verbosity=2)
