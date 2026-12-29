"""Shipped content isolation, at the real Git and manifest boundary."""

import io
import json
import sys
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

sys.path[:0] = [str(Path(__file__).resolve().parents[1]), str(Path(__file__).resolve().parent)]
import release_content as content
import release_prepare as prepare
from _release_fixture import NEXT_PIN, PACKAGES, PIN, Repository
from lib import release_cargo

JS = "@sparq-org/sparq"
SOLID = "@sparq-org/solid-server"
ENGINE = {JS, "sparq-rdf", "ghcr.io/sparq-org/sparq-server", "CLI archives", "crate:engine"}


class ContentTest(Repository):
    def changed(self, old, new="HEAD"):
        before = content.fingerprints(self.repo, old)
        after = content.fingerprints(self.repo, new)
        self.assertEqual(set(before), set(PACKAGES.values()) | ENGINE)
        for item in [*before.values(), *after.values()]:
            self.assertFalse(item.error, item.error)
        return content.compare(after, before)[0]

    def test_docs_ci_tests_dev_and_unrelated_lock_changes_ship_nothing(self):
        self.commit(
            "fix!: must not trigger a release",
            **{
                "crates/engine/tests/integration.rs": "new test",
                "crates/dev/src/lib.rs": "test only",
                "crates/engine/README.md": "doc",
                "js/test/web.mjs": "test",
                "crates/engine/src/tests.rs": "unit",
                "crates/engine/examples/foo.rs": "example",
                "js/bench/wrapper.ts": "bench",
                "js/unrelated/src/hidden.ts": "separate workspace",
                "js/src/client.test.ts": "test",
                "crates/engine/benches/query.rs": "bench",
                ".github/workflows/tests.yml": "tests",
                ".github/workflows/release.yml": "name: release",
                ".github/workflows/build-matrix.yml": "name: new CI\nrun: cargo auditable build --release -p server\n",
                **self.edit("Cargo.lock", "9.8.7", "10.0.0"),
            },
        )
        self.assertEqual(self.changed(self.base), set())
        with self.assertRaises(prepare.NoChanges):
            prepare.prepare(self.repo)

    def test_engine_vendored_and_js_boundaries(self):
        engine = self.commit("fix: runtime", **{"crates/engine/src/lib.rs": "new engine"})
        self.assertEqual(self.changed(self.base), ENGINE)
        vendor = self.commit("fix: interpreter", **{"vendor/codec/src/lib.rs": "new codec"})
        self.assertEqual(self.changed(engine), ENGINE)
        wrapper = self.commit("fix: npm", **{"js/src/index.ts": "updated"})
        self.assertEqual(self.changed(vendor), {JS})
        self.commit("fix: host", **{"packages/solid-server/src/host.js": "updated"})
        self.assertEqual(self.changed(wrapper), {SOLID})

    def test_optional_build_and_dev_dependencies(self):
        before = self.commit("fix: enabled", **{"crates/extra/src/lib.rs": "added"})
        self.assertEqual(self.changed(self.base), {JS})
        after = self.commit("fix: builder", **{"crates/builder/build.rs": "build input"})
        self.assertEqual(self.changed(before), {JS})
        off = self.commit("chore: switch feature", **self.edit("js/package.json", "--features on ", ""))
        self.assertEqual(self.changed(after), {JS})
        production = self.commit("fix: no longer enabled", **{"crates/extra/src/lib.rs": "different"})
        self.assertEqual(self.changed(off), set())
        self.commit("fix: only a test helper", **{"crates/dev/src/lib.rs": "changed helper"})
        self.assertEqual(self.changed(production), set())

    def test_transitive_registry_bump_selects_just_its_users(self):
        self.commit("deps(web): update indirect (#56)", **self.edit("Cargo.lock", "4.3.2", "4.3.3"))
        self.assertEqual(self.changed(self.base), {JS})
        plan = prepare.prepare(self.repo)
        self.assertEqual(plan.version, "0.4.9")
        self.assertIn(b"deps(web): update indirect (#56)", plan.files["CHANGELOG.md"])
        self.assertIn(b"`sparq-rdf`", plan.files["CHANGELOG.md"])
        self.assertIn(b"sparq-rdf==0.4.8", plan.files["README.md"])
        self.assertIn(b"@sparq-org/sparq@0.4.9", plan.files["README.md"])

    def test_npm_resolution_uses_only_reachable_modules(self):
        package = json.loads((self.repo / "js/package.json").read_text())
        package["dependencies"] = {"parse": "^3"}
        lock = json.loads((self.repo / "package-lock.json").read_text())
        lock["packages"].update(
            {
                "node_modules/parse": {"version": "3.0.4", "dependencies": {"reader": "1"}},
                "node_modules/reader": {"version": "1.0.0"},
                "node_modules/other": {"version": "2.0.0"},
            }
        )
        before = self.commit("feat: add parser", **{"js/package.json": package, "package-lock.json": lock})
        lock["packages"]["node_modules/reader"]["version"] = "1.1.0"
        after = self.commit("deps: reader", **{"package-lock.json": lock})
        self.assertEqual(self.changed(before), {JS})
        lock["packages"]["node_modules/other"]["version"] = "2.0.1"
        self.commit("deps: other", **{"package-lock.json": lock})
        self.assertEqual(self.changed(after), set())

    def test_recipe_toolchain_and_profiles(self):
        docker = self.commit("build: change image", **self.edit("Dockerfile", "scratch", "alpine"))
        self.assertEqual(self.changed(self.base), {"ghcr.io/sparq-org/sparq-server"})
        profile = self.commit("build: optimisation", **self.edit("Cargo.toml", '"s"', '"z"'))
        self.assertEqual(self.changed(docker), {JS})
        self.commit("build: compiler", **self.edit("rust-toolchain.toml", "stable", "nightly"))
        self.assertEqual(self.changed(profile), ENGINE)

    def test_only_the_package_using_a_new_wasm_pack_recipe_is_changed(self):
        path = ".github/workflows/publish.yml"
        workflow = """jobs:
  binding:
    defaults:
      run:
        working-directory: js
    steps:
      - uses: installer
        with:
          version: v0.15.0
  server:
    defaults:
      run:
        working-directory: packages/solid-server
    steps:
      - uses: installer
        with:
          version: v0.15.0
"""
        baseline = self.commit("ci: job wiring", **{path: workflow})
        edit = workflow.replace("v0.15.0", "v0.15.1", 1)
        bumped = self.commit("build: bump wasm-pack", **{path: edit})
        self.assertEqual(self.changed(baseline), {JS})
        self.commit(
            "ci: change runner", **{path: edit.replace("    steps:", "    runs-on: other\n    steps:")}
        )
        self.assertEqual(self.changed(bumped), set())

    def test_feature_aliases_weak_edges_and_target_specific_dependencies(self):
        self.assertEqual(
            release_cargo.features('--features "a b" --features=c,d -Fe --no-default-features'),
            {"a", "b", "c", "d", "e"},
        )
        active, flags, _ = release_cargo.expanded(
            {"default": ["one", "weak?/x", "two/y", "one"], "one": ["dep:one"]}, {"default"}
        )
        self.assertEqual(active, {"one", "two"})
        self.assertEqual(flags, {"weak": {"x"}, "two": {"y"}})
        vendor = (self.repo / "vendor/codec/Cargo.toml").read_text()
        baseline = self.commit(
            "feat: native only",
            **{
                "vendor/codec/Cargo.toml": vendor
                + """
[target.'cfg(not(target_arch = "wasm32"))'.dependencies]
dev = { path = "../../crates/dev" }
"""
            },
        )
        self.commit("fix: native input", **{"crates/dev/src/lib.rs": "new"})
        self.assertEqual(self.changed(baseline), ENGINE - {JS})

    def test_desktop_uses_its_own_lock_frontend_and_tool_recipe(self):
        lock = json.loads((self.repo / "package-lock.json").read_text())
        lock["packages"]["gui/app"] = {"name": "ui", "version": "0.4.8"}
        initial = self.commit(
            "feat: desktop",
            **{
                "gui/src-tauri/tauri.conf.json": {
                    "version": "0.4.8",
                    "build": {"frontendDist": "../app/out"},
                },
                "gui/src-tauri/Cargo.toml": '[package]\nname="desktop"\nversion="0.4.8"\n[workspace]\n',
                "gui/src-tauri/Cargo.lock": '[[package]]\nname="desktop"\nversion="0.4.8"\n',
                "gui/src-tauri/src/main.rs": "app",
                "gui/app/package.json": {
                    "name": "ui",
                    "version": "0.4.8",
                    "private": True,
                    "scripts": {"build:tauri": "node build.mjs"},
                },
                "gui/app/build.mjs": "first",
                "package.json": {"private": True, "workspaces": ["js", "packages/*", "gui/app"]},
                "package-lock.json": lock,
                ".github/workflows/release.yml": "TAURI_CLI_VERSION: '2'\nrun: cargo tauri build --features gui\n",
            },
        )
        first = content.fingerprints(self.repo, initial)
        self.assertTrue(first["desktop archives"].value)
        self.commit("fix: frontend", **{"gui/app/build.mjs": "next"})
        next_tree = content.fingerprints(self.repo)
        self.assertEqual(content.compare(next_tree, first)[0], {"desktop archives"})
        plan = prepare.prepare(self.repo)
        for path in (
            "gui/src-tauri/tauri.conf.json",
            "gui/src-tauri/Cargo.toml",
            "gui/src-tauri/Cargo.lock",
            "gui/app/package.json",
        ):
            self.assertIn(b"0.4.9", plan.files[path])
        self.commit("chore: version only", **plan.files)
        self.assertEqual(content.compare(content.fingerprints(self.repo), next_tree)[0], set())

    def test_fingerprint_command_outputs_every_product_and_fails_on_a_bad_ref(self):
        output, error = io.StringIO(), io.StringIO()
        with redirect_stdout(output), redirect_stderr(error):
            self.assertEqual(content.main(["--repo-root", str(self.repo), "v0.4.8"]), 0)
            self.assertEqual(content.main(["--repo-root", str(self.repo), "missing"]), 1)
        entries = json.loads(output.getvalue())["v0.4.8"]
        self.assertEqual(set(entries), set(PACKAGES.values()) | ENGINE)
        self.assertRegex(entries[JS], "^[a-f0-9]{64}$")
        self.assertIn("Cannot determine shipped content", error.getvalue())

    def test_version_and_pin_alone_do_not_change_fingerprints(self):
        previous = self.commit("fix: engine", **{"crates/engine/src/lib.rs": "edited"})
        plan = prepare.prepare(self.repo)
        self.commit("chore(release): prepare v0.4.9", **plan.files, **{PIN: NEXT_PIN})
        self.assertEqual(self.changed(previous), set())

    def test_unknown_is_changed_even_if_both_inputs_unknown(self):
        self.commit("deps: incomplete", **self.edit("Cargo.lock", '"indirect"]', '"missing"]'))
        fp = content.fingerprints(self.repo)[JS]
        self.assertIn("missing", fp.error)
        self.assertTrue(fp.differs(fp))
        self.assertTrue(fp.differs(None))


if __name__ == "__main__":
    unittest.main()
