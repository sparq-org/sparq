#!/usr/bin/env python3
"""A cached browser bundle is only ever the one this commit would build.

Run: python3 scripts/tests/test_wasm_bundle.py
"""

from __future__ import annotations

import ast
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _yaml_seam import running_in_ci, yaml_or_local_skip  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
ACTION = "./.github/actions/wasm-bundle"
MISS = "steps.cache.outputs.cache-hit != 'true'"

_spec = importlib.util.spec_from_file_location("wasm_bundle", ROOT / "scripts/wasm_bundle.py")
wasm_bundle = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(wasm_bundle)

FIXTURE = {
    "Cargo.toml": '[workspace.dependencies]\nshared = { path = "crates/shared" }\nserde = "1"\n'
    '[patch.crates-io]\nforked = { path = "vendor/forked" }\n',
    "Cargo.lock": "",
    "rust-toolchain.toml": "",
    ".cargo/config.toml": "",
    ".github/actions/wasm-bundle/action.yml": "",
    "scripts/wasm_bundle.py": "",
    "js/package.json": "{}",
    "js/scripts/copy.mjs": "",
    "crates/sparq-wasm/Cargo.toml": "[dependencies]\nshared = { workspace = true }\n"
    'serde.workspace = true\nrand = "1"\n'
    "[target.'cfg(unix)'.build-dependencies]\nbuilder = { path = \"../builder\" }\n"
    '[dev-dependencies]\ntester = { path = "../tester" }\n',
    "crates/sparq-wasm/src/lib.rs": "",
    "crates/shared/Cargo.toml": '[dependencies]\ndeep = { path = "../deep", optional = true }\n',
    "crates/shared/src/lib.rs": "",
    "crates/deep/Cargo.toml": "",
    "crates/deep/src/lib.rs": "",
    "crates/builder/Cargo.toml": "",
    "crates/builder/src/lib.rs": "",
    "crates/tester/Cargo.toml": "",
    "crates/tester/src/lib.rs": "",
    "crates/shared-other/src/lib.rs": "",
    "vendor/forked/Cargo.toml": "",
    "vendor/forked/src/lib.rs": "",
}


class Key(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name).resolve()
        for name, text in FIXTURE.items():
            self.write(name, text)
        subprocess.run(["git", "init", "-q", self.root], check=True)
        self.key = self.add_and_key()

    def write(self, name: str, text: str) -> None:
        (self.root / name).parent.mkdir(parents=True, exist_ok=True)
        (self.root / name).write_text(text)

    def add_and_key(self) -> str:
        subprocess.run(["git", "-C", self.root, "add", "-A"], check=True)
        return wasm_bundle.key(self.root, "web")

    def test_every_input_changes_the_key_and_nothing_else_does(self) -> None:
        outside = {"crates/tester/src/lib.rs", "crates/tester/Cargo.toml", "crates/shared-other/src/lib.rs"}
        for name, text in FIXTURE.items():
            if name.endswith(".json"):
                changed = '{"a": 1}'
            else:
                changed = text + "# changed\n"
            with self.subTest(name=name):
                self.write(name, changed)
                (self.assertEqual if name in outside else self.assertNotEqual)(
                    self.add_and_key(), self.key
                )
                self.write(name, text)
        self.assertEqual(self.add_and_key(), self.key)

    def test_a_new_file_in_a_dependency_changes_the_key(self) -> None:
        self.write("crates/deep/src/extra.rs", "")
        self.assertNotEqual(self.add_and_key(), self.key)

    def test_the_bundles_of_one_crate_do_not_share_a_key(self) -> None:
        self.assertNotEqual(wasm_bundle.key(self.root, "node"), self.key)

    def test_an_uncommitted_input_is_an_error(self) -> None:
        subprocess.run(["git", "-C", self.root, "rm", "-rq", "--cached", "crates/deep"], check=True)
        with self.assertRaises(SystemExit):
            wasm_bundle.key(self.root, "web")

    def test_a_file_cargo_read_outside_the_key_is_reported(self) -> None:
        inside = f"{self.root}/crates/deep/src/lib.rs {self.root}/target/x/out/gen.rs /registry/a.rs"
        out = f"{self.root}/target/a.wasm: "
        self.assertEqual(wasm_bundle.uncovered(self.root, "web", out + inside), [])
        for stray in ("crates/shared-other/src/lib.rs", "data/table.ttl"):
            self.assertEqual(
                wasm_bundle.uncovered(self.root, "web", f"{out}{inside} {self.root}/{stray}"), [stray]
            )
        with self.assertRaises(SystemExit):
            wasm_bundle.uncovered(self.root, "web", "elsewhere: /registry/a.rs")

    def test_an_include_that_leaves_its_crate_is_reported(self) -> None:
        """cargo writes the path as the source spelled it, so it starts inside a covered crate."""
        read = f"{self.root}/target/a.wasm: {self.root}/crates/deep/src"
        for spelled, expected in (
            ("../../../data/table.ttl", ["data/table.ttl"]),
            ("../../shared-other/src/lib.rs", ["crates/shared-other/src/lib.rs"]),
            ("../../shared/src/lib.rs", []),
            ("../README.md", []),
        ):
            with self.subTest(spelled=spelled):
                self.assertEqual(
                    wasm_bundle.uncovered(self.root, "web", f"{read}/{spelled}"), expected
                )
        self.write("data/table.ttl", "")
        (self.root / "crates/deep/table.ttl").symlink_to("../../data/table.ttl")
        self.assertEqual(
            wasm_bundle.uncovered(self.root, "web", f"{read}/../table.ttl"), ["data/table.ttl"]
        )


class Wiring(unittest.TestCase):
    def test_every_bundle_names_a_real_build(self) -> None:
        for name, (crate, profile, package, script, outputs) in wasm_bundle.BUNDLES.items():
            with self.subTest(bundle=name):
                command = json.loads((ROOT / package / "package.json").read_text())["scripts"][script]
                self.assertIn(f"/crates/{crate} ", command)
                self.assertIn("--release" if profile == "release" else f"--profile {profile} ", command)
                wasm_bundle.key(ROOT, name)
                # The cache restores over the checkout, so an output may hold no tracked file.
                tracked = subprocess.run(
                    ["git", "-C", ROOT, "ls-files", *outputs], capture_output=True, text=True, check=True
                ).stdout
                self.assertEqual(tracked, "")

    def test_the_action_restores_only_the_exact_key_and_saves_only_from_main(self) -> None:
        yaml = yaml_or_local_skip(whole_file=False)
        steps = yaml.safe_load((ROOT / ACTION / "action.yml").read_text())["runs"]["steps"]
        by_use = {step["uses"].split("@")[0]: step for step in steps if "uses" in step}
        exact = {"path": "${{ steps.bundle.outputs.paths }}", "key": "${{ steps.bundle.outputs.key }}"}
        self.assertEqual(by_use["actions/cache/restore"]["with"], exact)
        self.assertNotIn("if", by_use["actions/cache/restore"])
        self.assertEqual(by_use["actions/cache/save"]["with"], exact)
        self.assertEqual(
            by_use["actions/cache/save"]["if"], f"{MISS} && github.ref == 'refs/heads/main'"
        )
        build = steps[-2]
        self.assertIn('wasm_bundle.py build "$BUNDLE"', build["run"])
        self.assertEqual(build["if"], MISS)
        self.assertFalse([step for step in steps if "continue-on-error" in step])

    def test_installers_ship_every_optional_bundle(self) -> None:
        yaml = yaml_or_local_skip(whole_file=False)
        sync = (ROOT / "gui/app/scripts/sync-wasm.mjs").read_text()
        listing = sync.split("for (const [dir, tool] of ", 1)[1].split(") {", 1)[0]
        bundles = {name for name, _ in ast.literal_eval(listing)}
        self.assertTrue(bundles)
        jobs = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())["jobs"]
        desktop = jobs["gui-bundle"]
        self.assertIn("gui-wasm", desktop["needs"])
        source = jobs["gui-wasm"]
        self.assertEqual(source["needs"], "setup")
        self.assertEqual(source["runs-on"], "ubuntu-latest")
        self.assertEqual(source.get("if"), desktop.get("if"))
        # The installers are optional, so a failure here must not hold up the release.
        self.assertIs(source["continue-on-error"], True)
        steps = source["steps"]
        upload = next(s for s in steps if s.get("uses", "").startswith("actions/upload-artifact@"))
        self.assertNotIn("run_attempt", upload["with"]["name"])
        paths = upload["with"]["path"].splitlines()
        builds = [s for s in steps[:steps.index(upload)] if s.get("working-directory") == "js"]
        commands = [line for step in builds for line in step["run"].splitlines()]
        for bundle in bundles:
            self.assertIn(f"npm run build:{bundle}-wasm", commands)
            self.assertIn(f"crates/sparq-{bundle}-wasm/pkg", paths)
        steps = desktop["steps"]
        build = next(s for s in steps if s.get("run") == "npm run build:tauri")
        self.assertEqual(build["env"]["SPARQ_REQUIRE_ALL_BUNDLES"], "1")
        download = next(
            s for s in steps[:steps.index(build)]
            if s.get("uses", "").startswith("actions/download-artifact@")
        )
        self.assertEqual(download["with"], {"name": upload["with"]["name"], "path": "crates/"})
        for step in (*builds, upload, download, build):
            self.assertNotIn("if", step)
            self.assertNotIn("continue-on-error", step)

    @unittest.skipUnless(running_in_ci() or shutil.which("node"), "The installer requires Node.js")
    def test_installer_sync_rejects_missing_bundle(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            script = "gui/app/scripts/sync-wasm.mjs"
            for path in [script, "packages/sparq-client/scripts/hash-asset.mjs"]:
                (root / path).parent.mkdir(parents=True)
                shutil.copyfile(ROOT / path, root / path)
            (root / "js/wasm").mkdir(parents=True)
            for name in ["sparq_wasm.js", "sparq_wasm_bg.wasm"]:
                (root / "js/wasm" / name).touch()
            for strict in ["0", "1"]:
                result = subprocess.run(
                    ["node", root / script], capture_output=True, text=True,
                    env={**os.environ, "SPARQ_REQUIRE_ALL_BUNDLES": strict},
                )
                self.assertIn("Inference unavailable", result.stderr)
                self.assertEqual(result.returncode, int(strict))

    def test_consumers(self) -> None:
        yaml = yaml_or_local_skip(whole_file=False)
        used = {}
        for path in sorted((ROOT / ".github/workflows").glob("*.y*ml")):
            for job in yaml.safe_load(path.read_text(encoding="utf-8"))["jobs"].values():
                for step in job.get("steps", []):
                    if step.get("uses") == ACTION:
                        self.assertIn(step["with"]["bundle"], wasm_bundle.BUNDLES)
                        used.setdefault(path.name, set()).add(step["with"]["bundle"])
        # js.yml is the lane that tests every published bundle, and runs on main after any change.
        steps = yaml.safe_load((ROOT / ".github/workflows/js.yml").read_text())["jobs"]["js"]["steps"]
        web = next(i for i, step in enumerate(steps) if step.get("with") == {"bundle": "web"})
        self.assertIn("npm run check:wasm-types", [step.get("run") for step in steps[web:]])
        self.assertEqual(used["js.yml"], {"web", "node", "dl", "eye", "lws", "n3js"})
        for workflow in ("gui.yml", "pages.yml"):
            with self.subTest(workflow=workflow):
                self.assertLessEqual({"geo", "vectors", "policy", "prov", "fedclient", "zk-exact"}, used[workflow])
        for workflow in ("pages.yml", "site-e2e.yml", "nightly-full-sweep.yml"):
            self.assertIn("policy", used[workflow], workflow)
        # A package published or released is always built from source in that run.
        self.assertFalse({"publish.yml", "release.yml"} & used.keys())


if __name__ == "__main__":
    unittest.main()
