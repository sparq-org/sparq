#!/usr/bin/env python3
"""Execute the real GUI staging step against hermetic installer fixtures.

Uses /bin/bash (3.2 on macOS), overridable with RELEASE_TEST_BASH. No builds,
network, GitHub credentials, or publication calls are needed.
"""

import os
from pathlib import Path
import shlex
import subprocess
import tempfile
import unittest

import sys

# #5820: local runs without PyYAML skip this module instead of erroring; CI still
# hard-fails on a missing PyYAML (see scripts/tests/_yaml_seam.py).
sys.path.insert(0, str(Path(__file__).resolve().parent))
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()


ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())
STEP = next(step for step in WORKFLOW["jobs"]["gui-bundle"]["steps"]
            if step.get("name") == "Stage GUI bundles")
BASH = os.environ.get("RELEASE_TEST_BASH", "/bin/bash")


class TestGuiStaging(unittest.TestCase):
    def stage(self, label, files, *, script=None, block_output=False):
        with tempfile.TemporaryDirectory(prefix="sparq staging ") as tmp:
            root = Path(tmp)
            bundles = root / "gui/src-tauri/target/release/bundle"
            for relative, content in files.items():
                path = bundles / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(content)
            if block_output:
                (root / "gui-bundles").write_text("not a directory")
            command = (STEP["run"] if script is None else script).replace(
                "${{ matrix.label }}", label)
            self.assertNotIn("${{", command)
            result = subprocess.run(
                [BASH, "--noprofile", "--norc", "-e", "-o", "pipefail", "-c", command],
                cwd=root, env={"PATH": os.defpath, "VERSION": "v0.1.2"},
                capture_output=True, text=True, timeout=10,
            )
            output = root / "gui-bundles"
            staged = {p.name: p.read_bytes() for p in output.iterdir()} if output.is_dir() else {}
            return result, staged

    def test_every_matrix_platform_preserves_installer_bytes_and_names(self):
        fixtures = {
            "arm64-darwin": ("aarch64", {"dmg/Sparq arm.dmg": ("dmg", b"arm dmg")}),
            "x64-darwin": ("x86_64", {"dmg/Sparq intel.dmg": ("dmg", b"intel dmg")}),
            "x64-linux": ("amd64", {
                "deb/Sparq linux.deb": ("deb", b"deb"),
                "appimage/Sparq linux.AppImage": ("AppImage", b"appimage"),
                "rpm/Sparq linux.rpm": ("rpm", b"rpm"),
            }),
            "arm64-linux": ("arm64", {
                "deb/Sparq arm.deb": ("deb", b"arm deb"),
                "appimage/Sparq arm.AppImage": ("AppImage", b"arm appimage"),
            }),
            "win-x64": ("x64", {
                "msi/Sparq windows.msi": ("msi", b"msi"),
                "nsis/Sparq setup.exe": ("-setup.exe", b"nsis"),
            }),
        }
        rows = WORKFLOW["jobs"]["gui-bundle"]["strategy"]["matrix"]["include"]
        self.assertEqual(set(fixtures), {row["label"] for row in rows})
        for label, (arch, installers) in fixtures.items():
            with self.subTest(label=label):
                files = {path: content for path, (_, content) in installers.items()}
                # App directories, metadata, and nested files are not installers.
                files.update({"macos/Sparq.app/Contents/Info.plist": b"app",
                              "dmg/nested/ignore.dmg": b"nested", "dmg/ignore.txt": b"text"})
                result, staged = self.stage(label, files)
                self.assertEqual(result.returncode, 0, result.stderr)
                expected = {
                    f"sparq-gui_v0.1.2_{arch}{suffix if suffix.startswith('-') else '.' + suffix}": content
                    for suffix, content in installers.values()
                }
                self.assertEqual(staged, expected)

    def test_missing_or_non_installer_output_fails_closed(self):
        for files in ({}, {"macos/Sparq.app/Contents/Info.plist": b"app"}):
            with self.subTest(files=files):
                result, staged = self.stage("arm64-darwin", files)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("produced no installer bundles", result.stderr)
                self.assertEqual(staged, {})

    def test_unknown_platform_fails_closed(self):
        result, staged = self.stage("unknown", {"dmg/Sparq.dmg": b"dmg"})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no arch mapping", result.stderr)
        self.assertEqual(staged, {})

    def test_filesystem_failure_is_not_swallowed(self):
        result, staged = self.stage("arm64-darwin", {"dmg/Sparq.dmg": b"dmg"}, block_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(staged, {})

    def test_shell_options_remain_bash32_compatible_on_linux_ci(self):
        # Linux CI also enforces the option contract; actual macOS runs exercise Bash 3.2.
        options = [shlex.split(line) for line in STEP["run"].splitlines()
                   if line.strip().startswith("shopt ")]
        self.assertEqual(options, [["shopt", "-s", "nullglob"]])

    def test_original_globstar_failure_on_bash32(self):
        version = subprocess.check_output([BASH, "-c", "printf '%s' \"$BASH_VERSION\""], text=True)
        if not version.startswith("3.2."):
            self.skipTest("historical failure reproduction requires Bash 3.2")
        original = STEP["run"].replace("shopt -s nullglob", "shopt -s nullglob globstar")
        self.assertNotEqual(original, STEP["run"])
        result, staged = self.stage("arm64-darwin", {"dmg/Sparq.dmg": b"dmg"}, script=original)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("globstar: invalid shell option name", result.stderr)
        self.assertEqual(staged, {})

    def test_staging_and_regression_checks_cannot_be_softened(self):
        self.assertEqual(STEP["shell"], "bash")
        self.assertNotIn("if", STEP)
        self.assertNotIn("continue-on-error", STEP)
        ci = yaml.safe_load((ROOT / ".github/workflows/docs-quality.yml").read_text())
        checks = [step for job in ci["jobs"].values() for step in job.get("steps", [])
                  if "python3 scripts/tests/test_release_gui_staging.py" in step.get("run", "")]
        self.assertEqual(len(checks), 1)
        self.assertNotIn("if", checks[0])
        self.assertNotIn("continue-on-error", checks[0])


class TestGuiReleaseNotes(unittest.TestCase):
    """#3772: a failed `soft` bundle row looks successful to `release`, so the notes must be
    derived from the installers that arrived."""

    STEPS = WORKFLOW["jobs"]["release"]["steps"]
    INSTALLERS = {
        "sparq-gui_v0.1.2_aarch64.dmg": "sparq-gui-arm64-darwin.dmg",
        "sparq-gui_v0.1.2_x86_64.dmg": "sparq-gui-x64-darwin.dmg",
        "sparq-gui_v0.1.2_x64.msi": "sparq-gui-win-x64.msi",
        "sparq-gui_v0.1.2_x64-setup.exe": "sparq-gui_v0.1.2_x64-setup.exe",
        "sparq-gui_v0.1.2_amd64.AppImage": "sparq-gui-x64-linux.AppImage",
        "sparq-gui_v0.1.2_amd64.deb": "sparq-gui-x64-linux.deb",
        "sparq-gui_v0.1.2_arm64.AppImage": "sparq-gui-arm64-linux.AppImage",
        "sparq-gui_v0.1.2_arm64.deb": "sparq-gui-arm64-linux.deb",
    }

    def notes(self, assets):
        step = next(s for s in self.STEPS if s.get("id") == "aliases")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "release-assets").mkdir()
            for name in assets:
                (root / "release-assets" / name).write_bytes(b"x")
            subprocess.run(
                [BASH, "--noprofile", "--norc", "-e", "-c", step["run"]], cwd=root, check=True,
                env={"PATH": os.defpath, "VERSION": "v0.1.2", "GITHUB_OUTPUT": str(root / "out")},
                capture_output=True, timeout=10,
            )
            return (root / "out").read_text()

    def test_notes_name_exactly_what_was_published(self):
        names = list(self.INSTALLERS)
        for shipped in (names, names[1:], names[:1], []):
            with self.subTest(shipped=shipped):
                notes = self.notes(shipped)
                self.assertTrue(notes.startswith("gui-notes=") and notes.count("\n") == 1, notes)
                present, _, missing = notes.partition("Not in this release")
                for name, alias in self.INSTALLERS.items():
                    self.assertEqual(f"`{alias}`" in present, name in shipped)
                    self.assertEqual(f"`{alias}`" in missing, name not in shipped)
        self.assertIn("Installers in this release: none.", self.notes([]))

    def test_release_body_uses_the_notes_and_hardcodes_no_installer(self):
        body = next(s for s in self.STEPS if s.get("name") == "Create release")["with"]["body"]
        self.assertIn("${{ steps.aliases.outputs.gui-notes }}", body)
        self.assertNotRegex(body, r"\.(dmg|msi|exe|deb|AppImage)\b")


class TestTauriCliPins(unittest.TestCase):
    def test_every_row_pins_the_binary_for_its_own_platform(self):
        triples = {
            "arm64-darwin": "aarch64-apple-darwin.zip",
            "x64-darwin": "x86_64-apple-darwin.zip",
            "x64-linux": "x86_64-unknown-linux-gnu.tgz",
            "arm64-linux": "aarch64-unknown-linux-gnu.tgz",
            "win-x64": "x86_64-pc-windows-msvc.zip",
        }
        rows = WORKFLOW["jobs"]["gui-bundle"]["strategy"]["matrix"]["include"]
        self.assertEqual({r["label"]: r["tauri_cli"] for r in rows}, triples)
        digests = {r["tauri_cli_sha256"] for r in rows}
        self.assertEqual(len(digests), len(rows))
        for digest in digests:
            self.assertRegex(digest, r"^[0-9a-f]{64}$")


if __name__ == "__main__":
    unittest.main()
