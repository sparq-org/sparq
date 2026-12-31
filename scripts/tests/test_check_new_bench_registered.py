#!/usr/bin/env python3
# Hermetic tests for the proactive merge-gate G3 — new-bench->registry+
# dashboard (bead sq-ncvq.6, epic sq-ncvq).
#
# Hermetic w.r.t. git/network: imports scripts/check-new-bench-registered.py and
# drives its pure evaluate() entry point against FIXTURE diff/registry/dashboard
# data — NO live git and NO subprocess. main() uses --changed-files and
# --base-ids so it never shells out (it does read the
# committed in-repo bench/benchmarks.d/ + dashboard.js, which are deterministic
# files, not git/network state).
#
# Run:  python3 scripts/tests/test_check_new_bench_registered.py
# (stdlib only; no pytest required — also discoverable by `pytest`.)

from __future__ import annotations

import importlib.util
import sys
import tempfile
import unittest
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


g3 = _load("check_new_bench_registered", "check-new-bench-registered.py")


def _added(paths: list[str]) -> list[str]:
    """A `git diff --name-status` added-files fixture → the parsed added list."""
    _, added = g3.parse_status_lines([f"A\t{p}" for p in paths])
    return added


def _registry(entries: list[dict]) -> dict:
    """What the loader returns for these entries: {id, source?, invoke?, featured_false?}."""
    suites = []
    for e in entries:
        suite = {k: v for k, v in e.items() if k != "featured_false"}
        if e.get("featured_false"):
            suite["featured"] = False
        suites.append(suite)
    return {"benchmark": suites, "crate_exemptions": {}}


def _ids(registry: dict) -> set[str]:
    return {s["id"] for s in registry["benchmark"]}


_DASHBOARD = (
    "var FEATURED_SUITES = [\n"
    "  { key: 'WatDiv', title: 'WatDiv', aliases: ['watdiv'] },\n"
    "  { key: 'GeoSPARQL', title: 'GeoSPARQL', aliases: ['geosparql', 'geo'] },\n"
    "];\n"
)
_FEATURED = g3.dashboard_featured_text(_DASHBOARD)


# --------------------------------------------------------------------------- #
# T2 — a new bench/<suite>/ directory.
# --------------------------------------------------------------------------- #
class NewSuiteDirTest(unittest.TestCase):
    def test_git_paths(self):
        path = "bench/new/café file"
        with patch.object(g3.subprocess, "run") as run:
            run.return_value.stdout = "D\0gone\0R090\0old\0" + path + "\0"
            self.assertEqual(g3.git_diff("main"), (["gone", path], [path]))
            self.assertIn("-z", run.call_args.args[0])
            run.return_value.stdout = path + "\0bench/other/file\0"
            self.assertEqual(g3.git_base_bench_suites("main"), {"new", "other"})
            self.assertIn("-z", run.call_args.args[0])

    def test_rename_and_copy_into_new_directory(self):
        _, added = g3.parse_status_lines([
            "R100\tbench/old/a file\tbench/new/a file\r\n",
            "C090\tbench/old/b\tbench/copy/b", "D\tbench/old/c",
            "R095\tbench/old/x\tbench/old/y",
        ])
        self.assertEqual(added[0], "bench/new/a file")
        self.assertEqual(g3.added_bench_suites(added, {"old"}), ["new", "copy"])

    def test_base_tree_error_is_not_an_empty_tree(self):
        error = g3.subprocess.CalledProcessError(1, "git ls-tree", stderr="bad ref")
        with patch.object(g3.subprocess, "run", side_effect=error), self.assertRaises(SystemExit):
            g3.git_base_bench_suites("missing")

    def test_unregistered_unfeatured_capability_suite_fails_both(self):
        # A brand-new capability suite dir with NO registry entry + NO dashboard
        # row → both (a) and (b) are missing. Two files under the same suite dir
        # must still de-dup to ONE detected suite.
        added = _added(["bench/sparkle/run.sh", "bench/sparkle/queries/q1.rq"])
        v = g3.evaluate(
            added, registry=_registry([]), base_ids=set(), featured_text=_FEATURED
        )
        self.assertEqual(len(v), 1)
        label, missing = v[0]
        self.assertEqual(label, "sparkle")
        self.assertEqual(len(missing), 2)
        joined = " ".join(missing)
        self.assertIn("registered", joined)
        self.assertIn("FEATURED_SUITES", joined)

    def test_registered_and_featured_passes(self):
        # Registered (source references bench/sparkle/) AND its family token is
        # in FEATURED_SUITES → PASS. (We feature it by alias 'geo' here via a
        # geo-family suite to reuse the fixture dashboard.)
        added = _added(["bench/geo-extra/run.sh"])
        reg = _registry([{"id": "geo-extra-bench", "source": "bench/geo-extra/run.sh"}])
        v = g3.evaluate(added, registry=reg, base_ids=set(), featured_text=_FEATURED)
        self.assertEqual(v, [])  # 'geo' family token is featured

    def test_registered_but_unfeatured_capability_fails_dashboard_only(self):
        added = _added(["bench/sparkle/run.sh"])
        reg = _registry([{"id": "sparkle-bench", "source": "bench/sparkle/run.sh"}])
        v = g3.evaluate(added, registry=reg, base_ids=set(), featured_text=_FEATURED)
        self.assertEqual(len(v), 1)
        _, missing = v[0]
        self.assertEqual(len(missing), 1)
        self.assertIn("FEATURED_SUITES", missing[0])

    def test_featured_false_flag_waives_dashboard(self):
        added = _added(["bench/sparkle/run.sh"])
        reg = _registry(
            [
                {
                    "id": "sparkle-bench",
                    "source": "bench/sparkle/run.sh",
                    "featured_false": True,
                }
            ]
        )
        v = g3.evaluate(added, registry=reg, base_ids=set(), featured_text=_FEATURED)
        self.assertEqual(v, [])  # featured=false is the escape hatch

    def test_noncapability_family_exempt_from_dashboard(self):
        # A new bench/cli-foo/ dir is a non-capability runner family: registered
        # (to avoid the (a) miss) and NOT featured → still PASS (exempt from b).
        added = _added(["bench/cli-foo/run.sh"])
        reg = _registry([{"id": "cli-foo-bench", "source": "bench/cli-foo/run.sh"}])
        v = g3.evaluate(added, registry=reg, base_ids=set(), featured_text=_FEATURED)
        self.assertEqual(v, [])

    def test_noncapability_family_still_needs_registry(self):
        # Even a non-capability family must be REGISTERED.
        added = _added(["bench/cli-foo/run.sh"])
        v = g3.evaluate(
            added, registry=_registry([]), base_ids=set(), featured_text=_FEATURED
        )
        self.assertEqual(len(v), 1)
        _, missing = v[0]
        self.assertEqual(len(missing), 1)
        self.assertIn("registered", missing[0])

    def test_preexisting_suite_dir_not_flagged(self):
        # A file added under an ALREADY-EXISTING suite dir is not a new suite.
        added = _added(["bench/watdiv/queries/extra.rq"])
        v = g3.evaluate(
            added,
            registry=_registry([]),
            base_ids=set(),
            featured_text=_FEATURED,
            base_suites={"watdiv"},
        )
        self.assertEqual(v, [])

    def test_non_bench_paths_ignored(self):
        added = _added(["crates/sparq-core/src/store.rs", "research/notes.md"])
        v = g3.evaluate(
            added, registry=_registry([]), base_ids=set(), featured_text=_FEATURED
        )
        self.assertEqual(v, [])


# --------------------------------------------------------------------------- #
# T1 — a new registry id (no new dir).
# --------------------------------------------------------------------------- #
class NewRegistryIdTest(unittest.TestCase):
    def test_unfeatured_entry_does_not_excuse_a_sibling(self):
        entries = [{"id": "sparkle-one", "source": "bench/sparkle/a", "featured": False},
                   {"id": "sparkle-two", "source": "bench/sparkle/b"}]
        for order in (entries, entries[::-1]):
            with self.subTest(order):
                v = g3.evaluate([], registry=_registry(order), base_ids=set(), featured_text=_FEATURED)
                self.assertEqual([key for key, _ in v], ["sparkle"])

    def test_commented_card_does_not_count(self):
        js = "var FEATURED_SUITES = [\n// { key: 'sparkle' },\n{key:'geo'}\n];"
        body = g3.dashboard_featured_text(js)
        self.assertTrue(g3.is_featured(body, "geo", "geo"))
        self.assertFalse(g3.is_featured(body, "sparkle", "sparkle"))

    def test_new_id_capability_unfeatured_fails(self):
        # A new id (present at HEAD, absent at base) for a capability family with
        # no dashboard row → flagged for the dashboard miss (registry is satisfied
        # by construction).
        base = _registry([{"id": "old-bench", "source": "bench/old/run.sh"}])
        head = _registry(
            [
                {"id": "old-bench", "source": "bench/old/run.sh"},
                {"id": "sparkle-bench", "source": "bench/sparkle/run.sh"},
            ]
        )
        # No new DIR added (the dir already existed at base) — only the id is new.
        v = g3.evaluate(
            [],
            registry=head,
            base_ids=_ids(base),
            featured_text=_FEATURED,
            base_suites={"sparkle", "old"},
        )
        self.assertEqual(len(v), 1)
        label, missing = v[0]
        self.assertEqual(label, "sparkle")  # keyed on the referenced suite dir
        self.assertEqual(len(missing), 1)
        self.assertIn("FEATURED_SUITES", missing[0])

    def test_new_id_featured_passes(self):
        base = _registry([{"id": "old-bench", "source": "bench/old/run.sh"}])
        head = _registry(
            [
                {"id": "old-bench", "source": "bench/old/run.sh"},
                {"id": "watdiv-extra", "source": "bench/watdiv/run.sh"},
            ]
        )
        v = g3.evaluate(
            [],
            registry=head,
            base_ids=_ids(base),
            featured_text=_FEATURED,
            base_suites={"watdiv", "old"},
        )
        self.assertEqual(v, [])  # watdiv is featured

    def test_new_id_featured_false_passes(self):
        base = _registry([])
        head = _registry(
            [
                {
                    "id": "sparkle-bench",
                    "source": "bench/sparkle/run.sh",
                    "featured_false": True,
                }
            ]
        )
        v = g3.evaluate(
            [],
            registry=head,
            base_ids=_ids(base),
            featured_text=_FEATURED,
            base_suites={"sparkle"},
        )
        self.assertEqual(v, [])

    def test_dir_and_id_dedup_to_one_violation(self):
        # A PR that adds bench/sparkle/ AND its new id reports ONE violation, not two.
        added = _added(["bench/sparkle/run.sh"])
        head = _registry([{"id": "sparkle-bench", "source": "bench/sparkle/run.sh"}])
        v = g3.evaluate(added, registry=head, base_ids=set(), featured_text=_FEATURED)
        self.assertEqual(len(v), 1)
        self.assertEqual(v[0][0], "sparkle")

    def test_no_new_id_no_new_dir_passes(self):
        reg = _registry([{"id": "old-bench", "source": "bench/old/run.sh"}])
        v = g3.evaluate(
            [], registry=reg, base_ids=_ids(reg), featured_text=_FEATURED
        )
        self.assertEqual(v, [])


# --------------------------------------------------------------------------- #
# Unit helpers.
# --------------------------------------------------------------------------- #
class HelperTest(unittest.TestCase):
    def test_registry_blocks_parses_featured_false(self):
        text = _registry(
            [
                {"id": "a", "source": "bench/a/x", "featured_false": True},
                {"id": "b", "source": "bench/b/x"},
            ]
        )
        blocks = g3.registry_blocks(text)
        self.assertEqual(len(blocks), 2)
        self.assertTrue(blocks[0]["featured_false"])
        self.assertFalse(blocks[1]["featured_false"])

    def test_block_for_suite_matches_dir_token(self):
        text = _registry([{"id": "a", "invoke": "run bench/foo-bar/run.sh now"}])
        blocks = g3.registry_blocks(text)
        self.assertIsNotNone(g3.block_for_suite(blocks, "foo-bar"))
        self.assertIsNone(g3.block_for_suite(blocks, "foo"))  # prefix must not match

    def test_suite_for_block_does_not_leak_shell_text(self):
        # A multi-word `invoke` that embeds `bench/<suite>/… && cargo bench` must
        # yield the clean suite token, never the trailing shell text. (Real
        # registry source/invoke values carry a trailing slash, e.g.
        # `bench/zk-trace/{Cargo.toml,README.md}`.)
        text = _registry(
            [
                {
                    "id": "x",
                    "invoke": "cd bench/zk-trace/ && cargo bench  # then bench/other/y",
                }
            ]
        )
        block = g3.registry_blocks(text)[0]
        self.assertEqual(g3.suite_for_block(block), "zk-trace")

    def test_suite_family_strips_variant(self):
        self.assertEqual(g3.suite_family("zk-compose"), "zk")
        self.assertEqual(g3.suite_family("qlever-100m"), "qlever")
        self.assertEqual(g3.suite_family("watdiv"), "watdiv")

    def test_new_registry_ids_diff(self):
        base = _registry([{"id": "a", "source": "x"}])
        head = _registry([{"id": "a", "source": "x"}, {"id": "b", "source": "y"}])
        self.assertEqual(g3.new_registry_ids(head, _ids(base)), ["b"])

    def test_added_bench_suites_excludes_preexisting_dirs(self):
        # A file ADDED inside a pre-existing suite dir is not a new suite (this is
        # what git_base_bench_suites() supplies in the live CI path).
        self.assertEqual(
            g3.added_bench_suites(["bench/zk/benches/new.rs"], {"zk", "watdiv"}),
            [],
        )
        # A brand-new suite dir is still detected.
        self.assertEqual(
            g3.added_bench_suites(["bench/brandnew/run.sh"], {"zk"}),
            ["brandnew"],
        )

    def test_added_bench_suites_token_charset_rejects_garbage(self):
        # Only valid dir-name components are treated as suite dirs.
        self.assertEqual(g3.added_bench_suites(["bench/ok-suite/x"], set()), ["ok-suite"])
        self.assertEqual(g3.added_bench_suites(["bench/CATALOG.md"], set()), [])

    def test_the_registry_directory_is_not_a_suite(self):
        self.assertEqual(g3.added_bench_suites(["bench/benchmarks.d/sp2b.toml"], set()), [])

    def test_a_suite_named_after_the_directory_wins_over_one_that_reads_it(self):
        blocks = g3.registry_blocks(_registry([
            {"id": "ci-bench", "source": "bench/sparkle/run.sh"},
            {"id": "sparkle-bench", "source": "bench/sparkle/run.sh", "featured_false": True},
        ]))
        self.assertEqual(g3.block_for_suite(blocks, "sparkle")["id"], "sparkle-bench")
        self.assertEqual(g3.block_for_suite(blocks[:1], "sparkle")["id"], "ci-bench")

    def test_normalize_base_handles_refs_heads(self):
        self.assertEqual(g3._normalize_base("refs/heads/main"), "origin/main")
        self.assertEqual(g3._normalize_base("main"), "origin/main")
        self.assertEqual(g3._normalize_base("origin/dev"), "origin/dev")


# --------------------------------------------------------------------------- #
# main() smoke — hermetic via --dry-run + --changed-files + --base-ids.
# --------------------------------------------------------------------------- #
class CrateCoverageTest(unittest.TestCase):
    @staticmethod
    def suite(crates=("public", "private"), exempt=None, **fields) -> dict:
        crates = list(crates) if isinstance(crates, tuple) else crates
        return {"benchmark": [{"id": "fixture", "status": "ok", "crates": crates, **fields}],
                "crate_exemptions": exempt or {}}

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "Cargo.toml").write_text(
            '[workspace]\nmembers = ["one", "two", "three"]\n'
            '[workspace.package]\npublish = false\n'
        )
        for directory, name, flags in (
            ("one", "public", ""),
            ("two", "private", "publish.workspace = true"),
            ("three", "internal", "publish = []"),
        ):
            path = self.root / directory
            path.mkdir()
            (path / "Cargo.toml").write_text(f'[package]\nname = "{name}"\n{flags}\n')

    def test_package_names_and_publish_flags(self):
        self.assertEqual(g3.crate_coverage(self.root, self.suite()), [])
        # A registry allowlist is publishable even if it excludes crates.io.
        with (self.root / "three" / "Cargo.toml").open("w") as f:
            f.write('[package]\nname = "internal"\npublish = ["other"]\n')
        self.assertIn("internal", g3.crate_coverage(self.root, self.suite())[0])

    def test_member_globs_and_exclusions(self):
        manifest = self.root / "Cargo.toml"
        manifest.write_text('[workspace]\nmembers = ["o*", "t*"]\nexclude = ["two"]\n')
        self.assertIn("private", g3.crate_coverage(self.root, self.suite())[0])
        self.assertEqual(g3.crate_coverage(self.root, self.suite(("public",))), [])
        self.assertIn("public", g3.crate_coverage(self.root, {})[0])

    def test_prose_and_inactive_suites_do_not_count(self):
        for reg in (self.suite((), source="crates/public"), self.suite("public"), self.suite([7])):
            self.assertIn("public", g3.crate_coverage(self.root, reg)[-1])
        inactive = self.suite(status="broken")
        self.assertIn("public", g3.crate_coverage(self.root, inactive)[0])

    def test_removed_member_and_stale_exemption(self):
        for reg in (self.suite(("public", "gone")), self.suite(exempt={"gone": "Thin binding"})):
            self.assertIn("gone", g3.crate_coverage(self.root, reg)[0])

    def test_exemptions_need_one_reason_and_no_active_suite(self):
        reason = {"public": "Measured through private"}
        self.assertEqual(g3.crate_coverage(self.root, {"crate_exemptions": reason}), [])
        self.assertIn("both", g3.crate_coverage(self.root, self.suite(exempt=reason))[0])
        for bad in ("  ", "first\nsecond", True):
            self.assertIn("one-line", g3.crate_coverage(
                self.root, {"crate_exemptions": {"public": bad}})[0])

    def test_new_published_member_fails_main_without_a_bench_diff(self):
        diff = self.root / "changes"
        diff.write_text("A\tfour/Cargo.toml\n")
        registry = self.root / "benchmarks.d"
        registry.mkdir()
        (registry / "fixture.toml").write_text(
            '[[benchmark]]\nid = "fixture"\nstatus = "ok"\ncrates = ["public", "private"]\n')
        ids = self.root / "ids"
        ids.write_text("fixture\n")
        args = ["--changed-files", str(diff), "--base-ids", str(ids)]
        with patch.object(g3, "REPO_ROOT", self.root), patch.object(g3, "BENCH_REGISTRY", registry):
            self.assertEqual(g3.main(args), 0)
            manifest = self.root / "Cargo.toml"
            manifest.write_text(manifest.read_text().replace('"three"', '"three", "four"'))
            (self.root / "four").mkdir()
            (self.root / "four" / "Cargo.toml").write_text('[package]\nname = "new"\n')
            self.assertEqual(g3.main(args), 1)
            self.assertEqual(g3.main(args + ["--advisory"]), 0)

    def test_a_registry_that_breaks_its_rules_fails_main(self):
        empty = self.root / "empty"
        empty.write_text("")
        registry = self.root / "benchmarks.d"
        registry.mkdir()
        (registry / "other.toml").write_text('[[benchmark]]\nid = "fixture"\n')
        args = ["--changed-files", str(empty), "--base-ids", str(empty)]
        with patch.object(g3, "REPO_ROOT", self.root), patch.object(g3, "BENCH_REGISTRY", registry):
            self.assertEqual(g3.main(args), 1)

    def test_live_registry_covers_workspace_and_retrieval_examples(self):
        reg = g3.load_registry()
        self.assertEqual(g3.crate_coverage(REPO_ROOT, reg), [])
        suite = next(b for b in reg["benchmark"] if b["id"] == "retrieval-allocations")
        self.assertEqual(suite["status"], "ok")
        self.assertEqual(set(suite["crates"]), {
            "sparq-introspect", "sparq-sim", "sparq-vectors", "sparq-nlq",
        })


class MainSmokeTest(unittest.TestCase):
    def _write(self, tmp: Path, name: str, text: str) -> str:
        p = tmp / name
        p.write_text(text, encoding="utf-8")
        return str(p)

    def test_dry_run_clean_diff_passes(self):
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            cf = self._write(tmp, "diff.txt", "A\tresearch/foo.md\n")
            ids = self._write(tmp, "ids.txt", "\n".join(_ids(g3.load_registry())))
            rc = g3.main(["--dry-run", "--changed-files", cf, "--base-ids", ids])
            self.assertEqual(rc, 0)

    def test_dry_run_reports_violation_but_exits_zero(self):
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            cf = self._write(tmp, "diff.txt", "A\tbench/zzznewsuite/run.sh\n")
            ids = self._write(tmp, "ids.txt", "")  # empty base registry
            rc = g3.main(["--dry-run", "--changed-files", cf, "--base-ids", ids])
            self.assertEqual(rc, 0)  # dry-run never fails


# --------------------------------------------------------------------------- #
# Back-catalogue guard: the gate must be GREEN against the current repo state.
# (A new suite landing later is caught by the diff; the committed registry +
# dashboard must agree with each other so the gate can ship HARD eventually.)
# --------------------------------------------------------------------------- #
class BackCatalogueTest(unittest.TestCase):
    def test_no_added_files_means_pass_on_current_repo(self):
        # With an empty added-list and identical base==head registry, the gate is
        # vacuously green — i.e. merely existing committed state never trips it.
        reg = g3.load_registry()
        featured = g3.dashboard_featured_text(g3._read(g3.DASHBOARD_JS))
        v = g3.evaluate([], registry=reg, base_ids=_ids(reg), featured_text=featured)
        self.assertEqual(v, [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
