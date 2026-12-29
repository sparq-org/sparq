"""Small local Git histories, with no remote, for the release tests."""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from lib.release_files import PIN, formatted

VERSION = "0.4.8"
PIN_DATA = {"sha256": list(range(32)), "image_id": list(range(8))}
NEXT_PIN = {"sha256": [73] * 32, "image_id": [4294967295] * 8}
HAND = "\n### Added\n\nKeep **this** exactly.  \n\n"
PACKAGES = {
    "js": "@sparq-org/sparq",
    "packages/solid-server": "@sparq-org/solid-server",
    "packages/eyereasoner-compat": "@sparq-org/eyereasoner-compat",
}


class Repository(unittest.TestCase):
    """The fixtures use ordinary files, a first-parent history and real annotated tags."""

    def git(self, *args):
        return subprocess.check_output(
            [
                "git",
                "-C",
                str(self.repo),
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgsign=false",
                *args,
            ],
            text=True,
        ).rstrip("\n")

    def write(self, name, value):
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(value, dict):
            value = formatted(value)
        path.write_bytes(value.encode() if isinstance(value, str) else value)
        return path

    def commit(self, subject, **changed):
        for path, value in changed.items():
            self.write(path, value)
        self.git("add", "--", *changed)
        self.git("commit", "--quiet", "-m", subject)
        return self.git("rev-parse", "HEAD")

    def edit(self, path, old, new):
        text = (self.repo / path).read_text()
        self.assertIn(old, text)
        return {path: text.replace(old, new)}

    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="release-fixture-")
        self.addCleanup(scratch.cleanup)
        self.repo = Path(scratch.name).resolve()
        self.git("init", "--quiet", "-b", "main")
        members = ["engine", "web", "extra", "builder", "dev", "sparq-py", "server"]
        paths = ["crates/" + name for name in members]
        data = {
            "Cargo.toml": f"""[workspace]
members = {json.dumps(paths)}
[workspace.package]
version = "0.4.8" # preserve this 0.4.8 comment
[workspace.dependencies]
codec = {{ path = "vendor/codec", package = "codec-real" }}
[profile.release]
lto = true
[profile.release-wasm]
inherits = "release"
opt-level = "s"
""",
            "release-plz.toml": '[workspace]\npublish = false\n[[package]]\nname = "engine"\nversion_group = "all"\n',
            "rust-toolchain.toml": '[toolchain]\nchannel = "stable"\n',
            "vendor/codec/Cargo.toml": '[package]\nname = "codec-real"\nversion = "0.4.8"\n',
            "vendor/codec/src/lib.rs": "vendored",
            "CHANGELOG.md": (
                "# Changes\n\n## [Unreleased]\n" + HAND + "## [0.4.8] - 2020-01-01\n\n"
                "History\n\n[Unreleased]: https://example.org/project/compare/v0.4.8...HEAD\n"
            ),
            "docs/release.md": "# Releases\n\n### v0.4.8\n\nPreserve this past release.\n",
            "README.md": (
                "<!-- ANCHOR: release-install -->\n### v0.4.8 release install paths\n"
                "cargo install engine --version 0.4.8\n"
                "npm install @sparq-org/sparq@0.4.8 unrelated@0.4.8\n"
                "python -m pip install sparq-rdf==0.4.8\n"
                "<!-- ANCHOR_END: release-install -->\nKeep 0.4.8\n"
            ),
            "package.json": {"private": True, "workspaces": ["js", "packages/*"]},
            "js/src/index.ts": "wrapper",
            "js/unrelated/package.json": {"name": "separate", "version": VERSION},
            "packages/solid-server/src/host.js": "host",
            "packages/eyereasoner-compat/src/index.ts": "compat",
            "crates/sparq-py/pyproject.toml": (
                '[project]\nname="sparq-rdf"\ndynamic=["version"]\n'
                '[build-system]\nrequires=["maturin"]\n[tool.maturin]\n'
            ),
            "Dockerfile": "FROM scratch\nRUN cargo build --release -p server\n",
            ".github/workflows/build-matrix.yml": "run: cargo auditable build --release -p server\n",
            PIN: PIN_DATA,
        }
        lock = {"packages": {"": {"name": "root", "version": VERSION}}}
        for path, name in PACKAGES.items():
            package = {"name": name, "version": VERSION, "scripts": {}}
            if path == "js":
                package["scripts"] = {
                    "build": "npm run build:wasm",
                    "build:wasm": "wasm-pack build ../crates/web --features on --profile release-wasm",
                }
            data[path + "/package.json"] = package
            lock["packages"][path] = package.copy()
        data["package-lock.json"] = lock
        cargo_lock = ""
        for name in members:
            manifest = f'[package]\nname = "{name}"\nversion.workspace = true\n'
            if name != "engine":
                manifest += "publish = false\n"
            if name in ("server", "sparq-py", "web"):
                manifest += '[dependencies]\nengine = { path = "../engine", version = "0.4.8" }\n'
            if name == "engine":
                manifest += "[dependencies]\ncodec.workspace = true\n"
            if name == "web":
                manifest += """third = "0.4.8"
extra = { path = "../extra", optional = true }
[features]
on = ["dep:extra"]
[build-dependencies]
builder = { path = "../builder" }
[dev-dependencies]
dev = { path = "../dev" }
"""
            data["crates/" + name + "/Cargo.toml"] = manifest
            data["crates/" + name + "/src/lib.rs"] = name
            cargo_lock += f'[[package]]\nname = "{name}"\nversion = "0.4.8"\n'
            if name == "web":
                cargo_lock += 'dependencies = ["engine 0.4.8", "third", "dev"]\n'
        data["Cargo.lock"] = (
            cargo_lock
            + """[[package]]
name = "third"
version = "0.4.8"
source = "registry+example"
dependencies = ["indirect"]
[[package]]
name = "indirect"
version = "4.3.2"
source = "registry+example"
[[package]]
name = "unused"
version = "9.8.7"
source = "registry+example"
"""
        )
        self.base = self.commit("Start", **data)
        self.git("tag", "-a", "v0.4.8", "-m", "fixture release")
