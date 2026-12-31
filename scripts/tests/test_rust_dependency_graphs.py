#!/usr/bin/env python3
"""Detached graph coverage and failure propagation, without Cargo/network."""
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import tempfile
import tomllib
import unittest
from unittest.mock import patch
from types import SimpleNamespace

REPO = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("rust_dependency_graphs", REPO / "scripts/rust-dependency-graphs.py")
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


class GraphCoverage(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for manifest in gate.MANIFESTS:
            (self.root / manifest).parent.mkdir(parents=True, exist_ok=True)
            (self.root / manifest).write_text("[workspace]\n")
            (self.root / manifest.with_name("Cargo.lock")).write_text("version = 4\n")

    def test_each_independent_lock_is_required(self):
        # Keep an independent inventory, including the regression guest.
        self.assertEqual(tuple(map(str, gate.MANIFESTS)), (
            "Cargo.toml", "zk/sparql-evaluator/Cargo.toml",
            "zk/sparql-evaluator/methods/guest/Cargo.toml",
            "zk/sparql-evaluator/methods/guest-authrdf/Cargo.toml",
            "zk/sparql-evaluator/methods/guest-canon/Cargo.toml",
            "zk/sparql-evaluator/methods/guest-mpc-input/Cargo.toml",
            "proof-methods/Cargo.toml"))
        for missing in gate.MANIFESTS:
            with self.subTest(missing=str(missing)):
                lock = self.root / missing.with_name("Cargo.lock")
                lock.unlink()
                with patch.object(gate.subprocess, "run", return_value=SimpleNamespace(returncode=0, stdout="")) as run:
                    self.assertEqual(gate.run_graphs("fetch", self.root), 1)
                    self.assertEqual(run.call_count, len(gate.MANIFESTS) - 1)
                lock.write_text("version = 4\n")

    def test_child_failure_is_not_hidden_by_successful_siblings(self):
        for failing in range(len(gate.MANIFESTS)):
            with self.subTest(failing=failing):
                with patch.object(gate.subprocess, "run", side_effect=[
                    SimpleNamespace(returncode=int(i == failing)) for i in range(len(gate.MANIFESTS))
                ]) as run:
                    self.assertEqual(gate.run_graphs("deny-advisories", self.root), 1)
                    self.assertEqual(run.call_count, 7)

    def test_all_graph_successes_are_required(self):
        with patch.object(gate.subprocess, "run", return_value=SimpleNamespace(returncode=0, stdout="")) as run:
            self.assertEqual(gate.run_graphs("vet", self.root), 0)
            self.assertEqual(run.call_count, 7)
            for call in run.call_args_list:
                args = call.args[0]
                self.assertIn("--cargo-arg=--locked", args)
                self.assertIn("--locked", args)
                self.assertIn("--frozen", args)
                self.assertNotIn("--filter-graph", args)

    def test_deny_uses_one_absolute_policy_for_exactly_seven_manifests(self):
        self.assertEqual(len(gate.MANIFESTS), 7)
        for manifest in gate.MANIFESTS:
            self.assertEqual(gate.command("deny-integrity", manifest, self.root), [
                gate.os.environ.get("CARGO", "cargo"), "deny", "--manifest-path", str(manifest),
                "--config", str(self.root / "deny.toml"), "--locked", "check",
                "bans", "sources", "licenses",
            ])

    def test_cyclonedx_cannot_silently_change_the_locked_graph(self):
        def mutate(args, **kwargs):
            manifest = Path(args[args.index("--manifest-path") + 1])
            (self.root / manifest.with_name("Cargo.lock")).write_text("changed")
            self.assertEqual(kwargs["env"]["CARGO_NET_OFFLINE"], "true")
            self.assertIn("--all-features", args)
            self.assertIn("all", args)
            return SimpleNamespace(returncode=0)
        with patch.object(gate.subprocess, "run", side_effect=mutate):
            self.assertEqual(gate.run_graphs("sbom", self.root), 1)

    def metadata(self, missing=None):
        responses = []
        for i, manifest in enumerate(gate.MANIFESTS):
            name = f"member{i}"
            responses.append(json.dumps({"workspace_members": [name], "packages": [
                {"id": name, "name": name, "manifest_path": str(self.root / manifest)},
            ]}).encode())
            # Reset per call so a prior subTest's SBOM cannot satisfy a later `missing`.
            sbom = self.root / manifest.parent / f"{name}.cdx.json"
            sbom.unlink(missing_ok=True)
            if i != missing:
                sbom.write_text(json.dumps({
                    "bomFormat": "CycloneDX", "metadata": {"component": {"name": name}},
                }))
        return responses

    def test_sbom_inventory_includes_detached_guests(self):
        with patch.object(gate.subprocess, "check_output", side_effect=self.metadata()):
            paths = gate.sbom_paths(self.root)
        self.assertEqual(len(paths), 7)
        self.assertIn(Path("zk/sparql-evaluator/methods/guest/member2.cdx.json"), paths)
        self.assertIn(Path("zk/sparql-evaluator/methods/guest-authrdf/member3.cdx.json"), paths)
        self.assertIn(Path("zk/sparql-evaluator/methods/guest-canon/member4.cdx.json"), paths)
        self.assertIn(Path("zk/sparql-evaluator/methods/guest-mpc-input/member5.cdx.json"), paths)
        self.assertIn(Path("proof-methods/member6.cdx.json"), paths)

    def test_metadata_must_resolve_every_member(self):
        responses = self.metadata()
        data = json.loads(responses[0])
        data["workspace_members"].append("absent")
        responses[0] = json.dumps(data)
        with patch.object(gate.subprocess, "check_output", side_effect=responses):
            with self.assertRaisesRegex(ValueError, "incomplete workspace"):
                gate.sbom_paths(self.root)

    def test_root_sboms_cannot_mask_missing_guest_sbom(self):
        for missing in (2, 3, 4, 5):
            with self.subTest(missing=missing):
                with patch.object(gate.subprocess, "check_output", side_effect=self.metadata(missing=missing)):
                    with self.assertRaises(FileNotFoundError):
                        gate.sbom_paths(self.root)

    def test_path_patch_does_not_silently_bypass_upstream_audit(self):
        (self.root / "vendor/zk-sdk").mkdir(parents=True)
        metadata = self.root / "vendor/zk-sdk/UPSTREAM.json"
        packages = [{"name": name, "version": version} for name, version in gate.SDK_PATCHES.items()]
        metadata.write_text(json.dumps({"packages": packages}))
        (self.root / "supply-chain").mkdir()
        config = self.root / "supply-chain/config.toml"
        policy = "".join(f"[policy.{name}]\naudit-as-crates-io = true\n" for name in gate.SDK_PATCHES)
        for name in gate.SDK_PATCHES:
            for replacement in ["", f"[policy.{name}]\naudit-as-crates-io = false\n"]:
                with self.subTest(name=name, replacement=replacement):
                    config.write_text(policy.replace(f"[policy.{name}]\naudit-as-crates-io = true\n", replacement))
                    with patch.object(gate.subprocess, "run") as run:
                        with self.assertRaisesRegex(ValueError, "explicit upstream audit policy"):
                            gate.patch_policy(self.root)
                        run.assert_not_called()
        config.write_text(policy)
        with patch.object(gate.subprocess, "run") as run:
            gate.patch_policy(self.root)
            self.assertEqual(run.call_args.args[0][-1], "vendor/zk-sdk/verify.py")
            self.assertTrue(run.call_args.kwargs["check"])
        for invalid in [[], packages[:-1], packages + [packages[0]],
                        packages[:-1] + [{**packages[-1], "version": "0.0.0"}]]:
            with self.subTest(invalid=invalid):
                metadata.write_text(json.dumps({"packages": invalid}))
                with self.assertRaisesRegex(ValueError, "six pinned packages"):
                    gate.patch_policy(self.root)

    def test_committed_sdk_patch_inventory(self):
        metadata = json.loads((REPO / "vendor/zk-sdk/UPSTREAM.json").read_text())
        self.assertEqual({p["name"]: p["version"] for p in metadata["packages"]}, gate.SDK_PATCHES)
        # Each guest workspace patches the guest-side SDK crates.
        guests = {"zk/sparql-evaluator/methods/guest/Cargo.toml",
                  "zk/sparql-evaluator/methods/guest-authrdf/Cargo.toml",
                  "zk/sparql-evaluator/methods/guest-canon/Cargo.toml",
                  "zk/sparql-evaluator/methods/guest-mpc-input/Cargo.toml"}
        self.assertTrue(guests <= set(map(str, gate.MANIFESTS)))
        for manifest in gate.MANIFESTS[1:]:
            lock = gate.tomllib.loads((REPO / manifest.with_name("Cargo.lock")).read_text())
            packages = [p for p in lock["package"] if p["name"] in gate.SDK_PATCHES]
            if str(manifest) == "proof-methods/Cargo.toml":
                # The exact prover uses registry Arkworks. Two crate names
                # overlap the older vendored SDK, but no SDK patch belongs here.
                self.assertCountEqual([p["name"] for p in packages],
                                      ["ark-crypto-primitives", "ark-relations"])
                for package in packages:
                    self.assertEqual(package["source"], "registry+https://github.com/rust-lang/crates.io-index")
                    self.assertIn("checksum", package)
                    self.assertNotEqual(package["version"], gate.SDK_PATCHES[package["name"]])
                continue
            selected = {p["name"]: p for p in packages}
            expected = set(gate.SDK_PATCHES)
            if str(manifest) in guests:
                expected -= {"risc0-build", "rzup"}
            self.assertEqual(set(selected), expected)
            for name, package in selected.items():
                self.assertEqual(package["version"], gate.SDK_PATCHES[name])
                self.assertNotIn("source", package)
                self.assertNotIn("checksum", package)

    def test_workflow_selector_and_watchdog_cover_nested_locks(self):
        workflow = (REPO / ".github/workflows/supply-chain.yml").read_text()
        # The workflow runs on main after every change and nightly (no path filter), so
        # every nested lock is covered by the graph actions below.
        table = tomllib.loads((REPO / "ci/post-merge.toml").read_text(encoding="utf-8"))
        self.assertEqual([set(suite) for suite in table["suite"]
                          if suite["workflow"] == "supply-chain.yml"], [{"workflow", "hours"}])
        self.assertIn("  schedule:\n", workflow)
        self.assertNotIn("    paths:", workflow)
        for action in ["deny-integrity", "deny-advisories", "fetch", "vet", "sbom", "sbom-paths", "patch-policy"]:
            self.assertIn(f"scripts/rust-dependency-graphs.py {action}", workflow)
        self.assertIn("verify.py --smoke", workflow)
        self.assertIn("verify.py --feature-matrix", workflow)
        self.assertIn("python3 vendor/zk-sdk/tests/test_provenance.py", workflow)
        self.assertIn("python3 vendor/zk-sdk/edge_matrix.py", workflow)
        # A producer failure must not disappear inside Bash process substitution.
        self.assertIn('sbom-paths > "$RUNNER_TEMP/rust-sbom-paths"', workflow)
        self.assertNotIn("<(python3 scripts/rust-dependency-graphs.py", workflow)
        watchdog = (REPO / ".github/workflows/dependency-monitoring.yml").read_text()
        self.assertIn("scripts/rust-dependency-graphs.py watch-advisories", watchdog)

    def test_every_tracked_lock_is_watched_or_recorded(self):
        # Locks of vendored packages are upstream files that no build here resolves.
        # The native composition workspace is pinned and reviewed with its proofs.
        unwatched = ("vendor/", "zk/native-composition/")
        tracked = subprocess.run(["git", "-C", str(REPO), "ls-files", "--", "*Cargo.lock"],
                                 check=True, capture_output=True, text=True).stdout.split()
        self.assertIn("Cargo.lock", tracked)
        watched = {str(m.with_name("Cargo.lock")) for m in gate.MANIFESTS + gate.STANDALONE}
        self.assertEqual({lock for lock in tracked if not lock.startswith(unwatched)}, watched)
        self.assertFalse(set(gate.MANIFESTS) & set(gate.STANDALONE))

    def test_only_the_watch_reads_the_standalone_locks(self):
        for manifest in gate.STANDALONE:
            (self.root / manifest).parent.mkdir(parents=True, exist_ok=True)
            (self.root / manifest).write_text("[workspace]\n")
            (self.root / manifest.with_name("Cargo.lock")).write_text("version = 4\n")
        for action in ("deny-advisories", "watch-advisories"):
            with patch.object(gate.subprocess, "run", return_value=SimpleNamespace(returncode=0)) as run:
                self.assertEqual(gate.run_graphs(action, self.root), 0)
            read = [Path(call.args[0][call.args[0].index("--manifest-path") + 1]) for call in run.call_args_list]
            standalone = gate.STANDALONE if action == "watch-advisories" else ()
            self.assertEqual(read, [*gate.MANIFESTS, *standalone])
            self.assertTrue(all(call.args[0][-2:] == ["check", "advisories"] for call in run.call_args_list))

    def test_the_lock_check_reads_every_lock_that_a_build_here_uses(self):
        tracked = subprocess.run(["git", "-C", str(REPO), "ls-files", "--", "*Cargo.lock"],
                                 check=True, capture_output=True, text=True).stdout.split()
        # Upstream files of vendored packages: no build here resolves them.
        ours = {lock for lock in tracked
                if not lock.startswith(("vendor/", "zk/native-composition/vendor"))}
        read = []

        def record(args, **kwargs):
            read.append(args)
            return SimpleNamespace(returncode=0, stderr="")
        with patch.object(gate.subprocess, "run", side_effect=record):
            self.assertEqual(gate.run_graphs("locks", REPO), 0)
        manifests = [Path(args[args.index("--manifest-path") + 1]) for args in read]
        self.assertEqual({str(m.with_name("Cargo.lock")) for m in manifests}, ours)
        for args in read:
            self.assertIn("--locked", args)
            self.assertIn("--workspace", args)
            self.assertNotIn("--dry-run", args)

    def test_cargo_refuses_a_lock_that_a_new_path_dependency_made_stale(self):
        def package(name, dependencies=""):
            (self.root / name / "src").mkdir(parents=True, exist_ok=True)
            (self.root / name / "src/lib.rs").write_text("")
            (self.root / name / "Cargo.toml").write_text(
                f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n'
                f"[workspace]\n[dependencies]\n{dependencies}")
        package("extra")
        package("used")
        package("detached", 'used = { path = "../used" }\n')
        manifest = Path("detached/Cargo.toml")
        env = {**gate.os.environ, "CARGO_NET_OFFLINE": "true"}
        subprocess.run(["cargo", "generate-lockfile", "--manifest-path", str(self.root / manifest)],
                       check=True, capture_output=True, env=env)
        def check():
            out = io.StringIO()
            with patch.multiple(gate, MANIFESTS=(manifest,), STANDALONE=(), NATIVE_COMPOSITION=manifest), \
                    patch.dict(gate.os.environ, env), contextlib.redirect_stdout(out):
                return gate.run_graphs("locks", self.root), out.getvalue()
        self.assertEqual(check()[0], 0)
        package("used", 'extra = { path = "../extra" }\n')
        code, out = check()
        self.assertEqual(code, 1)
        self.assertIn("::error file=detached/Cargo.lock::This lock is out of date", out)
        # Not found offline: Cargo failed, but that says nothing about the lock.
        package("used", 'no-such-crate-here = "1"\n')
        with patch.dict(gate.os.environ, {"CARGO_HOME": str(self.root / "empty")}):
            self.assertEqual(check()[0], 2)

    def test_each_fault_is_named_so_that_the_base_can_be_compared(self):
        vet = ('Vetting Failed!\n\n2 unvetted dependencies:\n  either:1.16.0 missing ["safe-to-deploy"]\n'
               '  itertools:0.16.0 missing ["safe-to-deploy"]\n\nrecommended audits for safe-to-deploy:\n'
               "    cargo vet diff either 1.15.0 1.16.0\n")
        deny = ("warning[duplicate]: found 2 duplicate entries for crate 'syn'\n  ├ syn v1.0.0\n\n"
                "error[rejected]: failed to satisfy license requirements\n  ┌─ Cargo.toml:4:12\n"
                "  ├ GPL-3.0 - GNU General Public License\n  ├ some-crate v1.2.3\n    └── a v0.1.0\n\n"
                "\x1b[31merror[source-not-allowed]\x1b[0m: detected 'git' source not explicitly allowed\n"
                "  ├ other v0.1.0\n\nbans ok, licenses FAILED, sources FAILED\n")
        stale = "error: cannot update the lock file x because --locked was passed to prevent this\n"
        audits = [f'{crate} has no audit record for ["safe-to-deploy"]' for crate in ("either:1.16.0", "itertools:0.16.0")]
        rules = ["some-crate v1.2.3: failed to satisfy license requirements (rejected)",
                 "other v0.1.0: detected 'git' source not explicitly allowed (source-not-allowed)"]
        for action, output, named in (
                ("vet", vet, audits), ("deny-integrity", deny, rules), ("fetch", stale, ["its lock is out of date"]),
                # Without a name for everything there is nothing to compare.
                ("vet", vet.replace("2 unvetted", "3 unvetted"), []), ("vet", vet + "ERROR x\n", []),
                ("vet", "Violations Found!\n", []), ("vet", "", []), ("fetch", "error: no network\n", []),
                ("fetch", stale + "error: no network\n", []),
                ("deny-integrity", deny + "error: failed to fetch\n", []), ("deny-integrity", "", []),
                ("deny-integrity", deny + "error[banned]: crate is banned\n", []),
                ("deny-integrity", deny + "2026-01-01 [ERROR] no config\n", [])):
            def run(args, output=output, **kwargs):
                self.assertEqual((kwargs["stdout"], kwargs["stderr"]), (subprocess.PIPE, subprocess.STDOUT))
                failed = args[args.index("--manifest-path") + 1] == "proof-methods/Cargo.toml"
                return SimpleNamespace(returncode=int(failed), stdout=output if failed else "warning: x\n")
            out = io.StringIO()
            with self.subTest(action=action, output=output), \
                    patch.object(gate.subprocess, "run", side_effect=run), contextlib.redirect_stdout(out):
                self.assertEqual(gate.run_graphs(action, self.root), 1 if named else 2)
                self.assertEqual([line for line in out.getvalue().splitlines() if line.startswith("::error")],
                                 [f"::error file=proof-methods/Cargo.lock::{fault}" for fault in named])
                self.assertIn(output, out.getvalue())

    def test_a_missing_lock_is_the_same_fault_in_any_folder(self):
        (self.root / "proof-methods/Cargo.lock").unlink()
        out = io.StringIO()
        with patch.object(gate.subprocess, "run", return_value=SimpleNamespace(returncode=0, stdout="")), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(gate.run_graphs("vet", self.root), 1)
        [line] = [line for line in out.getvalue().splitlines() if line.startswith("::error")]
        self.assertIn("proof-methods/Cargo.lock", line)
        self.assertNotIn(str(self.root), line)

    def test_a_lock_that_cargo_refuses_fails_the_run_and_is_named(self):
        for manifest in (*gate.STANDALONE, gate.NATIVE_COMPOSITION):
            (self.root / manifest).parent.mkdir(parents=True, exist_ok=True)
            (self.root / manifest).write_text("[workspace]\n")
            (self.root / manifest.with_name("Cargo.lock")).write_text("version = 4\n")

        stale = "error: cannot update the lock file x because --locked was passed to prevent this\n"
        for reasons, code in [({"proof-methods": stale}, 1), ({"proof-methods": "error: no network\n"}, 2),
                              ({"proof-methods": stale + "error: no network\n"}, 2),
                              ({"proof-methods": stale, "bench/ac": "error: no network\n"}, 2),
                              ({"proof-methods": "error: no network\n", "bench/ac": stale}, 2)]:
            def refuse(args, **kwargs):
                folder = str(Path(args[args.index("--manifest-path") + 1]).parent)
                return SimpleNamespace(returncode=101 if folder in reasons else 0, stderr=reasons.get(folder, "warning: x\n"))
            out = io.StringIO()
            with self.subTest(reasons=reasons), patch.object(gate.subprocess, "run", side_effect=refuse), \
                    contextlib.redirect_stdout(out):
                self.assertEqual(gate.run_graphs("locks", self.root), code)
                self.assertEqual(out.getvalue().count("::error"), len(reasons))
                self.assertIn("warning: x", out.getvalue())
                self.assertIn("::error file=proof-methods/Cargo.lock::", out.getvalue())


if __name__ == "__main__":
    unittest.main()
