"""Hermetic tests for scripts/publish-strip.py (the crates.io packaging-time feature strip).

Needs tomlkit (.github/requirements/publish-strip.txt), like the script itself.
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import re
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest import mock

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "scripts"))
SPEC = importlib.util.spec_from_file_location(
    "publish_strip", REPO_ROOT / "scripts" / "publish-strip.py"
)
strip = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(strip)


def _write(root: Path, rel: str, text: str) -> None:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def _fixture(root: Path, *, research_optional: bool = True, default_research=False) -> None:
    _write(
        root,
        "Cargo.toml",
        '[workspace]\nmembers = ["crates/*"]\n'
        'default-members = ["crates/server", "crates/zk", "crates/core"]\n'
        '[workspace.package]\nversion = "0.2.0"\n'
        '[patch.crates-io]\nspargebra = { path = "vendor/shim" }\n',
    )
    _write(root, "crates/core/Cargo.toml", '[package]\nname = "core"\nversion.workspace = true\n')
    _write(
        root,
        "crates/zk/Cargo.toml",
        '[package]\nname = "zk"\nversion.workspace = true\npublish = false\n',
    )
    optional = ", optional = true" if research_optional else ""
    default = '"zk-authz"' if default_research else '"http"'
    _write(
        root,
        "crates/server/Cargo.toml",
        '[package]\nname = "server"\nversion.workspace = true\n'
        "[features]\n"
        f"default = [{default}]\n"
        'http = ["dep:quinn-ish"]\n'
        'zk-authz = ["dep:zk", "dep:big"]\n'
        'zk-plus = ["zk-authz"]\n'
        'weak = ["core?/x"]\n'
        'probe = ["zk?/trace"]\n'
        "[dependencies]\n"
        'core = { path = "../core", version = "0.2.0" }\n'
        f'zk = {{ path = "../zk", version = "0.2.0"{optional} }}\n'
        'big = { version = "1", optional = true }\n'
        'quinn-ish = { version = "1", optional = true }\n'
        "[dev-dependencies]\n"
        'zk = { path = "../zk", version = "0.2.0" }\n'
        '[[example]]\nname = "zk_demo"\nrequired-features = ["zk-plus"]\n',
    )
    _write(
        root,
        "crates/conf/Cargo.toml",
        '[package]\nname = "conf"\nversion.workspace = true\npublish = false\n'
        '[dependencies]\nserver = { path = "../server", features = ["zk-authz"] }\n',
    )


class PublishStripTest(unittest.TestCase):
    def test_strips_optional_research_edge_and_dependent_features(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _fixture(root)
            self.assertEqual(strip.main(["--root", str(root)]), 0)
            server = tomllib.loads((root / "crates/server/Cargo.toml").read_text())
            self.assertNotIn("zk", server["dependencies"])
            # `big` was only reachable through the removed feature.
            self.assertNotIn("big", server["dependencies"])
            self.assertIn("quinn-ish", server["dependencies"])
            self.assertNotIn("zk", server.get("dev-dependencies", {}))
            self.assertEqual(
                set(server["features"]), {"default", "http", "weak", "probe"}
            )
            self.assertEqual(server["features"]["probe"], [])
            self.assertEqual(server["features"]["weak"], ["core?/x"])
            self.assertNotIn("example", server)
            self.assertIn("examples/zk_demo.rs", server["package"]["exclude"])
            ws = tomllib.loads((root / "Cargo.toml").read_text())
            self.assertEqual(ws["workspace"]["members"], ["crates/core", "crates/server"])
            self.assertEqual(ws["workspace"]["default-members"], ["crates/server", "crates/core"])
            self.assertNotIn("patch", ws)

    def test_check_mode_writes_nothing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _fixture(root)
            before = (root / "crates/server/Cargo.toml").read_text()
            self.assertEqual(strip.main(["--check", "--root", str(root)]), 0)
            self.assertEqual((root / "crates/server/Cargo.toml").read_text(), before)

    def test_does_not_write_an_empty_workspace(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = '[workspace]\nmembers = ["crates/*"]\n'
            _write(root, "Cargo.toml", manifest)
            _write(root, "crates/private/Cargo.toml", '[package]\nname = "private"\npublish = false\n')
            self.assertEqual(strip.main(["--root", str(root)]), 1)
            self.assertEqual((root / "Cargo.toml").read_text(), manifest)

    def test_refuses_non_optional_edge_to_unpublished_crate(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _fixture(root, research_optional=False)
            self.assertEqual(strip.main(["--check", "--root", str(root)]), 1)

    def test_refuses_stripping_a_default_feature(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _fixture(root, default_research=True)
            self.assertEqual(strip.main(["--check", "--root", str(root)]), 1)

    def test_a_stripped_feature_is_never_a_default_nor_a_published_dependency(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            _fixture(Path(tmp))
            members = strip.load_workspace(Path(tmp))
            removed_deps, _, removed_feats = strip.plan(members)
            for name in ("core", "server"):
                self.assertNotIn("default", removed_feats[name])
                self.assertNotIn("core", removed_deps[name])

    def test_check_tree_reports_each_record_that_went_stale(self) -> None:
        row = "| [`{0}`](https://crates.io/crates/{0}) | x | [g](https://x/blob/main/skills/{1}#a) |\n"
        core, server = row.format("sparq-core", "a/SKILL.md"), row.format("sparq-server", "a/SKILL.md")
        manifests = {"core": "", "server": '[dependencies]\nzk = { path = "../zk", optional = true }\n',
                     "zk": ""}
        fork = '[package]\nname = "sparq-spargebra"\nversion = "0.4.8"\n'
        spargebra = '{ package = "sparq-spargebra", version = "0.4.8", path = "vendor/spargebra" }'
        for page, change, expected in (
                (core + server, {}, []),
                (core + server, {"fork": fork.replace("0.4.8", "0.4.9")},
                 ["asks for sparq-spargebra 0.4.8, but vendor/spargebra holds sparq-spargebra 0.4.9"]),
                (core + server, {"fork": fork.replace("sparq-", "")}, ["holds spargebra 0.4.8"]),
                (core + server, {"fork": fork.replace("0.4.8", "0.4.6"),
                                 "spargebra": spargebra.replace("0.4.8", "0.4.6")},
                 ["0.4.6 has no resolve_iri_reference"]),
                (core + server, {"spargebra": '{ version = "0.4" }'}, ["is not the fork"]),
                (core, {}, ["no row for the published crate sparq-server"]),
                (core + server + row.format("sparq-zk", "a/SKILL.md"), {}, ["sparq-zk has a row but"]),
                (core + row.format("sparq-server", "b/SKILL.md"), {}, ["skills/b/SKILL.md, which does"]),
                (core + "| [`sparq-server`](x) | x | none |\n", {}, ["sparq-server links no usage"]),
                (core + server, {"server": '[dependencies]\nsparq-zk = { path = "../zk" }\n'},
                 ["non-optional dependencies on unpublished crate 'sparq-zk'"])):
            with self.subTest(page=page, change=change), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                change = dict(change)
                _write(root, "Cargo.toml",
                       '[workspace]\nmembers = ["crates/core", "crates/server", "crates/zk"]\n'
                       f'[workspace.dependencies]\nspargebra = {change.pop("spargebra", spargebra)}\n')
                _write(root, "vendor/spargebra/Cargo.toml", change.pop("fork", fork))
                for name, text in {**manifests, **change}.items():
                    private = "publish = false\n" if name == "zk" else ""
                    _write(root, f"crates/{name}/Cargo.toml",
                           f'[package]\nname = "sparq-{name}"\n{private}{text}')
                _write(root, "skills/a/SKILL.md", "")
                _write(root, strip.GUIDE, page)
                out = io.StringIO()
                # ci-fast has no tomlkit.
                with mock.patch.object(strip, "tomlkit", None), contextlib.redirect_stdout(out):
                    code = strip.main(["--check-tree", "--root", tmp])
                faults = [line for line in out.getvalue().splitlines() if line.startswith("  - ")]
                self.assertEqual((code, len(faults)), (int(bool(expected)), len(expected)), faults)
                for fault, part in zip(faults, expected):
                    self.assertIn(part, fault)

    def test_without_tomlkit_nothing_is_stripped_in_silence(self) -> None:
        for args in ([], ["--check"]):
            with mock.patch.object(strip, "tomlkit", None), self.assertRaises(SystemExit) as stopped:
                strip.main(args)
            self.assertIn("needs tomlkit", str(stopped.exception.code))


if __name__ == "__main__":
    unittest.main()
