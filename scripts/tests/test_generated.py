"""Scope and freshness tests for scripts/generated.py. No external toolchains."""
import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import generated as gen  # noqa: E402


class Scope(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.targets = {t.name: t for t in gen.targets()}

    def selected(self, *paths):
        return {name for name, target in self.targets.items() if target.affected(paths)}

    def test_only_related_targets(self):
        for path in ("README.md", "docs/guide.md", "crates/sparq-cli/src/main.rs",
                     "js/zk-query/test/consumer.test.js"):
            self.assertEqual(self.selected(path), set(), path)
        for path in ("crates/sparq-wasm/src/lib.rs", "crates/sparq-wasm/npm.toml",
                     "js/scripts/copy-wasm.mjs", "js/package.json",
                     "packages/sparq-client/scripts/sync-wasm-types.mjs",
                     "packages/sparq-client/src/generated/sparq_wasm.d.ts", "ci/generated/wasm.json"):
            self.assertEqual(self.selected(path), {"wasm"}, path)
        for path in ("zk/noir-query/core/src/new.nr", "zk/dual-leaf-v2/Nargo.toml",
                     "zk/compose/compose_core/src/lib.nr", "js/zk-query/scripts/build-circuits.mjs",
                     "js/zk-query/scripts/sources.mjs", "js/zk-query/assets/toolchain.pins.json",
                     "crates/sparq-zk-query/src/codegen.rs", gen.CATALOGUE,
                     "js/zk-query/assets/new.vk.hex", "js/zk-query/package-lock.json"):
            self.assertEqual(self.selected(path), {"catalogue"}, path)

    def test_shared_sources_and_tools(self):
        for path in ("Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".cargo/config.toml",
                     "crates/sparq-core/src/lib.rs", "vendor/spargebra/src/lib.rs"):
            self.assertTrue({"catalogue", "wasm"} <= self.selected(path), path)
        self.assertEqual(self.selected("scripts/generated.py"), set(self.targets))

    def test_deleted_or_renamed_output(self):
        paths = ("packages/sparq-client/src/generated/sparq_wasm.d.ts", "docs/moved.txt")
        self.assertEqual(self.selected(*paths), {"wasm"})

    def test_offline_refuses_before_first_write(self):
        for option, env in ((["--offline"], {}), ([], {"CARGO_NET_OFFLINE": "true"}),
                            ([], {"npm_config_offline": "1"})):
            with patch.dict(os.environ, env, clear=True), patch.object(gen, "run") as run, \
                    patch.object(sys, "argv", ["generated", "write", *option]), \
                    contextlib.chdir(gen.ROOT), contextlib.redirect_stderr(io.StringIO()) as err:
                with self.assertRaises(SystemExit):
                    gen.main()
                run.assert_not_called()
                self.assertIn("offline request", err.getvalue())

    def test_ci_uses_merge_plan_and_falls_back(self):
        for plan, expected in (
            (gen.side_checks.Plan(paths=("README.md",)), set()),
            (gen.side_checks.Plan(paths=(gen.CATALOGUE,)), {"catalogue"}),
            (gen.side_checks.Plan(everything="missing parent"), set(self.targets)),
        ):
            with patch.object(gen.side_checks, "make_plan", return_value=plan), \
                    patch.object(gen, "run") as run, patch.object(sys, "argv", ["generated", "check", "--ci"]), \
                    contextlib.chdir(gen.ROOT), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(gen.main(), 0)
                self.assertEqual({call.args[0].name for call in run.call_args_list}, expected)


class Freshness(unittest.TestCase):
    def setUp(self):
        stack = contextlib.ExitStack()
        self.addCleanup(stack.close)
        stack.enter_context(contextlib.chdir(stack.enter_context(tempfile.TemporaryDirectory())))
        self.names = ["source", "output", "generator.py"]
        stack.enter_context(patch.object(gen, "files", return_value=self.names))
        self.target = gen.Target("sample", ("source", "generator.py"), ("output",),
                                 ("python3 generator.py",))
        Path("source").write_text("original")
        Path("generator.py").write_text(
            "from pathlib import Path\nPath('output').write_bytes(Path('source').read_bytes())\n"
        )
        gen.run(self.target, True)

    def test_rebuild_and_drift(self):
        gen.run(self.target, False)
        for name in self.names:
            with self.subTest(name=name):
                path = Path(name)
                original = path.read_bytes()
                path.write_bytes(original + b"\n")
                with self.assertRaisesRegex(ValueError, "changed"):
                    gen.run(self.target, False)
                path.write_bytes(original)
        Path("source").write_text("revision")
        gen.run(self.target, True)
        self.assertEqual(Path("output").read_text(), "revision")
        gen.run(self.target, False)

    def test_failed_generator_cannot_refresh_receipt(self):
        before = Path(self.target.receipt).read_bytes()
        Path("generator.py").write_text("raise SystemExit(2)")
        with self.assertRaises(subprocess.CalledProcessError):
            gen.run(self.target, True)
        self.assertEqual(Path(self.target.receipt).read_bytes(), before)
        with self.assertRaises(ValueError):
            gen.run(self.target, False)

    def test_missing_output(self):
        self.names.remove("output")
        with self.assertRaisesRegex(ValueError, "missing output"):
            gen.run(self.target, False)

    def test_only_manifest_lints_are_ignored(self):
        path = Path("Cargo.toml")
        manifest = '[workspace]\nmembers = ["a"]\n[dependencies]\nexample = "1"\n'
        path.write_text(manifest)
        before = gen.input_bytes(path)
        path.write_text(manifest + '[workspace.lints.rust]\nunused = "warn"\n[lints]\nworkspace = true\n')
        self.assertEqual(gen.input_bytes(path), before)
        for extra in ('[profile.dev]\nopt-level = 1', '[features]\nextra = []',
                      '[package.metadata.lints]\nother = true'):
            path.write_text(manifest + extra)
            self.assertNotEqual(gen.input_bytes(path), before)
        path.write_text(manifest.replace('"1"', '"2"'))
        self.assertNotEqual(gen.input_bytes(path), before)

    def test_require_receipt_rejects_first_replay_before_any_command(self):
        fresh = gen.Target("unbuilt", self.target.inputs, self.target.outputs, self.target.commands)
        with patch.object(subprocess, "run") as run:
            with self.assertRaisesRegex(ValueError, "full native rebuild"):
                gen.require_receipt(fresh)
            with self.assertRaisesRegex(ValueError, "full native rebuild"):
                gen.run(fresh, True, replay=True)
            run.assert_not_called()
        self.assertFalse(Path(fresh.receipt).exists())

    def test_replay_requires_a_valid_existing_receipt(self):
        valid = json.loads(Path(self.target.receipt).read_bytes())
        with patch.object(subprocess, "run") as run:
            with patch.object(Path, "read_bytes", side_effect=FileNotFoundError):
                with self.assertRaisesRegex(ValueError, "full native rebuild"):
                    gen.run(self.target, True, replay=True)
            for bad in ("{", "[]", "{}", json.dumps(dict(valid, inputs="bad")),
                        json.dumps(dict(valid, commands=[]))):
                Path(self.target.receipt).write_text(bad)
                with self.assertRaisesRegex(ValueError, "full native rebuild"):
                    gen.run(self.target, True, replay=True)
                self.assertEqual(Path(self.target.receipt).read_text(), bad)
            run.assert_not_called()

    def test_replay_rejects_changed_output(self):
        Path("output").write_text("stale")
        with patch.object(subprocess, "run"), self.assertRaisesRegex(ValueError, "full native rebuild"):
            gen.run(self.target, True, replay=True)


if __name__ == "__main__":
    unittest.main()
