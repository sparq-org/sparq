"""Read-only registry fixtures, including partial and byte-different rebuilds."""

from __future__ import annotations

import base64
import hashlib
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from contextlib import ExitStack, redirect_stderr, redirect_stdout
from pathlib import Path
from types import SimpleNamespace
from unittest import mock
from urllib.error import HTTPError

sys.path[:0] = [str(Path(__file__).resolve().parents[1]), str(Path(__file__).resolve().parent)]
import release_registry as registry
from _release_fixture import Repository
from lib import release_provenance as proof


def poison(*_args, **_kwargs):
    raise AssertionError("release registry test reached a network runner")


blocked = ExitStack()
blocked.enter_context(mock.patch.object(proof, "urlopen", poison))
for module in (proof, registry):
    blocked.enter_context(mock.patch.object(module, "bot_issues", SimpleNamespace(gh=poison, api=poison)))


def tearDownModule():
    blocked.close()


SHA = "8" * 40
NAME = "@sparq-org/sparq"
PYPI = "sparq-rdf"
VERSION = "0.4.9"
SDIST = "sparq_rdf-0.4.9.tar.gz"
WHEEL = "sparq_rdf-0.4.9-cp39-abi3-win_amd64.whl"
DIGEST = hashlib.sha256(b"source").hexdigest()
ENV = {
    "GITHUB_REF": "refs/tags/v0.4.9",
    "GITHUB_SHA": SHA,
    "PUBLISH_NPM": "true",
    "PUBLISH_PYPI": "true",
    "PUBLISH_SOLID_SERVER": "true",
    "PUBLISH_SOLID_SERVER_NATIVE": "false",
    "PUBLISH_EYEREASONER_COMPAT": "true",
    "PUBLISH_UNCHANGED": "false",
}


class Response(io.BytesIO):
    def __init__(self, url, body, status=200):
        super().__init__(body)
        self.status = status
        self.url = url


def encoded(value):
    return base64.b64encode(json.dumps(value).encode()).decode()


def npm_record(version=VERSION, name=NAME):
    checksum = b"q" * 64
    url = f"https://registry.npmjs.org/-/npm/v1/attestations/{name.replace('/', '%2f')}@{version}"
    dist = {
        "integrity": "sha512-" + base64.b64encode(checksum).decode(),
        "attestations": {"url": url, "provenance": {"predicateType": "https://slsa.dev/provenance/v1"}},
    }
    return {"name": name, "version": version, "dist": dist}


def npm_evidence(version=VERSION, name=NAME, sha=SHA, digest=None):
    source = "https://github.com/sparq-org/sparq"
    workflow = {"ref": "refs/tags/v" + version, "repository": source, "path": ".github/workflows/publish.yml"}
    dep = {"uri": f"git+{source}@refs/tags/v{version}", "digest": {"gitCommit": sha}}
    statement = {
        "predicateType": "https://slsa.dev/provenance/v1",
        "subject": [
            {
                "name": f"pkg:npm/{name.replace('@', '%40')}@{version}",
                "digest": {"sha512": digest or (b"q" * 64).hex()},
            }
        ],
        "predicate": {
            "buildDefinition": {"externalParameters": {"workflow": workflow}, "resolvedDependencies": [dep]}
        },
    }
    return {
        "attestations": [
            {
                "predicateType": "https://slsa.dev/provenance/v1",
                "bundle": {
                    "verificationMaterial": {"certificate": "test"},
                    "dsseEnvelope": {"payload": encoded(statement), "signatures": [{"sig": "test"}]},
                },
            }
        ]
    }


def npm_project(version=VERSION, name=NAME):
    return {"name": name, "dist-tags": {"latest": version}, "versions": {version: npm_record(version, name)}}


def pypi_project(filename=SDIST):
    return {
        "info": {"name": PYPI, "version": VERSION},
        "urls": [
            {
                "filename": filename,
                "yanked": False,
                "url": "https://files.pythonhosted.org/packages/" + filename,
                "digests": {"sha256": DIGEST},
            }
        ],
    }


def pypi_evidence(filename=SDIST, digest=DIGEST):
    statement = {
        "predicateType": "https://docs.pypi.org/attestations/publish/v1",
        "subject": [{"name": filename, "digest": {"sha256": digest}}],
    }
    return {
        "attestation_bundles": [
            {
                "publisher": {
                    "kind": "GitHub",
                    "repository": "sparq-org/sparq",
                    "environment": "pypi",
                    "workflow": "publish.yml",
                },
                "attestations": [
                    {
                        "envelope": {"statement": encoded(statement), "signature": "fixture"},
                        "verification_material": {"certificate": "cert", "transparency_entries": ["fixture"]},
                    }
                ],
            }
        ]
    }


class RegistryBoundary(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="release-registry-")
        self.addCleanup(scratch.cleanup)
        self.repo = Path(scratch.name)
        self.files = {SDIST: self.repo / SDIST, WHEEL: self.repo / WHEEL}
        self.files[SDIST].write_bytes(b"source")
        self.files[WHEEL].write_bytes(b"wheel")
        self.url = "https://registry.npmjs.org/@sparq-org%2fsparq"

    def test_network_poison(self):
        for runner in (proof.urlopen, registry.bot_issues.gh, proof.bot_issues.gh, registry.bot_issues.api):
            with self.assertRaisesRegex(AssertionError, "network"):
                runner()

    def test_only_real_404_means_absent(self):
        for code in (401, 403, 404, 429, 500, 503):
            with mock.patch.object(proof, "urlopen", side_effect=HTTPError(self.url, code, "", {}, None)):
                if code == 404:
                    self.assertIsNone(proof.npm_project(NAME))
                else:
                    with self.assertRaises(HTTPError):
                        proof.npm_project(NAME)
        for data in (b"null", b"{", b"[]", b'{"name":"x","name":"y"}', b"{}"):
            with (
                mock.patch.object(proof, "urlopen", return_value=Response(self.url, data)),
                self.assertRaises((ValueError, KeyError)),
            ):
                proof.npm_project(NAME)
        with (
            mock.patch.object(proof, "urlopen", return_value=Response("other", b"{}")),
            self.assertRaises(ValueError),
        ):
            proof.npm_project(NAME)
        with mock.patch.object(proof, "urlopen", side_effect=TimeoutError), self.assertRaises(TimeoutError):
            registry.choose_pypi(self.repo, PYPI, VERSION)
        with mock.patch.object(proof, "urlopen", side_effect=TimeoutError), self.assertRaises(TimeoutError):
            registry.choose_npm(self.repo, NAME, VERSION, SHA, force=True)

    def test_npm_retries_require_the_artifact_subject_tag_workflow_and_source(self):
        for force in (False, True):
            with mock.patch.object(proof, "fetch", side_effect=[npm_project(), npm_evidence()]):
                choice = registry.choose_npm(self.repo, NAME, VERSION, SHA, force=force)
                self.assertEqual((choice.publish, choice.version), (False, VERSION))
        for evidence in (
            None,
            {},
            npm_evidence(sha="a" * 40),
            npm_evidence(digest="7" * 128),
            npm_evidence(name="@sparq-org/solid-server"),
            npm_evidence(version="0.4.7"),
        ):
            with (
                mock.patch.object(proof, "fetch", side_effect=[npm_project(), evidence]),
                self.assertRaises(ValueError),
            ):
                registry.choose_npm(self.repo, NAME, VERSION, SHA)
        for field in ("provenance", "url"):
            package = npm_project()
            package["versions"][VERSION]["dist"]["attestations"].pop(field)
            with (
                mock.patch.object(proof, "fetch", return_value=package),
                self.assertRaises((ValueError, KeyError)),
            ):
                registry.choose_npm(self.repo, NAME, VERSION, SHA)
        invalid = npm_project()
        invalid["versions"][VERSION]["dist"].pop("attestations")
        with mock.patch.object(proof, "fetch", return_value=invalid), self.assertRaises(proof.MissingProof):
            registry.choose_npm(self.repo, NAME, VERSION, SHA)
        with mock.patch.object(proof, "fetch", return_value=None):
            self.assertTrue(registry.choose_npm(self.repo, NAME, VERSION, SHA).publish)

    def test_missing_pypi_files_are_selected_individually(self):
        with mock.patch.object(proof, "fetch", return_value=None):
            self.assertEqual(proof.pypi_missing(PYPI, VERSION, SHA, self.files), {SDIST, WHEEL})
        with mock.patch.object(proof, "fetch", side_effect=[pypi_project(), pypi_evidence()]):
            self.assertEqual(proof.pypi_missing(PYPI, VERSION, SHA, self.files), {WHEEL})
        both = pypi_project()
        self.files[WHEEL].write_bytes(b"source")
        both["urls"] += pypi_project(WHEEL)["urls"]
        responses = {
            "https://pypi.org/pypi/sparq-rdf/0.4.9/json": both,
            f"https://pypi.org/integrity/sparq-rdf/0.4.9/{SDIST}/provenance": pypi_evidence(),
            f"https://pypi.org/integrity/sparq-rdf/0.4.9/{WHEEL}/provenance": pypi_evidence(WHEEL),
        }
        with mock.patch.object(proof, "fetch", side_effect=responses.__getitem__) as fetch:
            self.assertEqual(proof.pypi_missing(PYPI, VERSION, SHA, self.files), set())
            self.assertCountEqual(fetch.call_args_list, [mock.call(url) for url in responses])
        with mock.patch.object(proof, "fetch", return_value=pypi_project()):
            self.assertTrue(registry.choose_pypi(self.repo, PYPI, VERSION).publish)

    def test_absent_or_incorrect_pypi_provenance_blocks_whole_upload(self):
        wrong = pypi_evidence()
        wrong["attestation_bundles"][0]["publisher"]["workflow"] = "other.yml"
        for evidence in (None, {}, wrong, pypi_evidence(WHEEL), pypi_evidence(digest="0" * 64)):
            with (
                mock.patch.object(proof, "fetch", side_effect=[pypi_project(), evidence]),
                self.assertRaises(proof.MissingProof),
            ):
                proof.pypi_missing(PYPI, VERSION, SHA, self.files)
        for invalid in (pypi_project("unrecognized.whl"), dict(pypi_project(), urls=[])):
            with mock.patch.object(proof, "fetch", return_value=invalid), self.assertRaises(ValueError):
                proof.pypi_missing(PYPI, VERSION, SHA, self.files)

    def test_malformed_and_yanked_metadata_never_authorize_a_skip(self):
        project = pypi_project()
        file = project["urls"][0]
        for rows in (
            [file, file],
            [file | {"yanked": True}],
            [file | {"yanked": None}],
            [file | {"filename": "../elsewhere"}],
            [file | {"digests": {"sha256": "bad"}}],
        ):
            with (
                mock.patch.object(proof, "fetch", return_value=project | {"urls": rows}),
                self.assertRaises(ValueError),
            ):
                registry.choose_pypi(self.repo, PYPI, VERSION)
        with (
            mock.patch.object(proof, "fetch", side_effect=[None, project]),
            self.assertRaisesRegex(ValueError, "contradictory"),
        ):
            registry.choose_pypi(self.repo, PYPI, VERSION)
        for latest in ("", "0.4.5", None):
            with (
                mock.patch.object(
                    proof, "fetch", return_value=npm_project() | {"dist-tags": {"latest": latest}}
                ),
                self.assertRaises(ValueError),
            ):
                registry.choose_npm(self.repo, NAME, VERSION, SHA)

    def test_entry_points_bind_to_the_workflow_tag_commit_and_missing_file_list(self):
        env = ENV | {
            "SIBLING_VERSIONS": json.dumps({NAME: VERSION}),
            "PACKAGE_RESULTS": json.dumps({NAME: VERSION}),
        }
        with (
            mock.patch.dict(os.environ, env),
            mock.patch.object(registry, "ROOT", self.repo),
            mock.patch.object(registry, "npm") as npm,
            mock.patch.object(registry, "pypi") as pypi,
            mock.patch.object(registry, "image") as image,
            mock.patch.object(registry, "report") as report,
            redirect_stderr(io.StringIO()),
        ):
            for command in ("native", "npm"):
                self.assertEqual(registry.main([command, "--manifest", "tmp/package.json", "--verify"]), 0)
                npm.assert_called_with(
                    Path("tmp/package.json"), VERSION, SHA, {NAME: VERSION}, True, command == "native"
                )
            for verify in (False, True):
                self.assertEqual(registry.main(["pypi", "--verify"] if verify else ["pypi"]), 0)
                pypi.assert_called_with(self.repo, self.repo / "dist", VERSION, SHA, verify)
            self.assertEqual(registry.main(["image"]), 0)
            image.assert_called_once_with(self.repo, VERSION, os.environ)
            self.assertEqual(registry.main(["report"]), 0)
            report.assert_called_once_with(VERSION, {NAME: VERSION})
            for bad in ({"GITHUB_REF": "refs/heads/main"}, {"GITHUB_SHA": "short"}):
                with mock.patch.dict(os.environ, bad):
                    self.assertEqual(registry.main(["report"]), 1)
            self.assertEqual(report.call_count, 1)

    def test_retry_of_native_package_is_also_per_version(self):
        native = "@sparq-org/solid-server-native-linux-x64"
        manifest = self.repo / "package.json"
        manifest.write_text(json.dumps({"name": native, "version": VERSION}))
        versions = {native: VERSION}
        for responses, want in (
            ([None], "publish"),
            ([npm_project(VERSION, native), npm_evidence(VERSION, native)], "skip"),
        ):
            log = io.StringIO()
            with mock.patch.object(proof, "fetch", side_effect=responses), redirect_stdout(log):
                registry.npm(manifest, VERSION, SHA, versions, False, True)
            self.assertEqual(log.getvalue(), want + "\n")
        with (
            mock.patch.object(
                proof, "fetch", side_effect=[npm_project(VERSION, native), npm_evidence(VERSION, native)]
            ),
            redirect_stdout(io.StringIO()),
        ):
            registry.npm(manifest, VERSION, SHA, versions, True, True)
        with (
            mock.patch.object(proof, "fetch", return_value=None),
            self.assertRaisesRegex(ValueError, "disappeared"),
        ):
            registry.npm(manifest, VERSION, SHA, {native: "0.4.8"}, False, True)

    def test_byte_different_rebuild_requires_original_digest_and_independent_build_provenance(self):
        self.files[SDIST].write_bytes(b"rebuilt differently")
        url = pypi_project()["urls"][0]["url"]
        with (
            mock.patch.object(proof, "fetch", side_effect=[pypi_project(), pypi_evidence()]),
            mock.patch.object(proof, "urlopen", return_value=Response(url, b"source")),
            mock.patch.object(proof.bot_issues, "gh") as verify,
        ):
            self.assertEqual(proof.pypi_missing(PYPI, VERSION, SHA, self.files), {WHEEL})
            verify.assert_called_once()
            args = verify.call_args.args
            self.assertEqual(args[:2], ("attestation", "verify"))
            self.assertEqual(Path(args[2]).name, SDIST)
            self.assertEqual(
                args[3:],
                (
                    "--repo",
                    "sparq-org/sparq",
                    "--signer-workflow",
                    "sparq-org/sparq/.github/workflows/publish.yml",
                    "--source-ref",
                    "refs/tags/v0.4.9",
                    "--source-digest",
                    SHA,
                ),
            )
        with (
            mock.patch.object(proof, "urlopen", return_value=Response(url, b"unexpected")),
            self.assertRaisesRegex(ValueError, "digest mismatch"),
        ):
            proof.verify_original(url, SDIST, DIGEST, VERSION, SHA)
        with (
            mock.patch.object(proof, "urlopen", return_value=Response(url, b"source")),
            mock.patch.object(proof.bot_issues, "gh", side_effect=subprocess.CalledProcessError(1, ["gh"])),
            self.assertRaises(subprocess.CalledProcessError),
        ):
            proof.verify_original(url, SDIST, DIGEST, VERSION, SHA)
        with self.assertRaisesRegex(ValueError, "URL"):
            proof.verify_original("https://elsewhere.test/" + SDIST, SDIST, DIGEST, VERSION, SHA)

    def test_only_missing_files_reach_packages_dir(self):
        dist = self.repo / "dist"
        dist.mkdir()
        for platform in (
            "win_amd64",
            "macosx_10_12_x86_64",
            "macosx_11_0_arm64",
            "manylinux2014_aarch64.manylinux_2_17_aarch64",
            "manylinux_2_17_x86_64",
        ):
            (dist / f"sparq_rdf-0.4.9-cp39-abi3-{platform}.whl").write_bytes(b"wheel")
        with self.assertRaisesRegex(ValueError, "incomplete"):
            proof.distributions(dist, PYPI, VERSION, 5)
        (dist / SDIST).write_bytes(b"source")
        with (
            mock.patch.object(registry, "python_name", return_value=PYPI),
            mock.patch.object(proof, "fetch", side_effect=[pypi_project(), pypi_evidence()]),
            mock.patch.object(registry, "output") as output,
        ):
            registry.pypi(self.repo, dist, VERSION, SHA, False)
            output.assert_called_once_with(publish=True)
        self.assertEqual(
            {p.name for p in (self.repo / "missing").iterdir()}, {p.name for p in dist.glob("*.whl")}
        )
        self.assertEqual(len(list(dist.iterdir())), 6)
        (dist / "foreign.whl").write_text("bad")
        with self.assertRaisesRegex(ValueError, "unexpected"):
            proof.distributions(dist, PYPI, VERSION, 5)

    def test_post_upload_poll_only_waits_for_replication(self):
        with mock.patch.object(registry.time, "sleep") as sleep:
            registry.wait_for(mock.Mock(side_effect=[False, proof.MissingProof(), True]))
            self.assertEqual(sleep.call_count, 2)
            with self.assertRaises(ValueError):
                registry.wait_for(lambda: False)
            with self.assertRaises(proof.MissingProof):
                registry.wait_for(mock.Mock(side_effect=proof.MissingProof()))
            sleep.reset_mock()
            with self.assertRaises(TimeoutError):
                registry.wait_for(mock.Mock(side_effect=TimeoutError()))
            sleep.assert_not_called()

    def test_release_notes_idempotent_and_preserve_other_manual_selections(self):
        body = "Existing release notes"
        first = registry.release_notes(body, VERSION, {NAME: VERSION, PYPI: "0.4.7"})
        self.assertIn("`@sparq-org/sparq` — published v0.4.9", first)
        self.assertIn("`sparq-rdf` — retained v0.4.7", first)
        self.assertEqual(registry.release_notes(first, VERSION, {PYPI: "0.4.7"}), first)
        updated = registry.release_notes(first, VERSION, {PYPI: VERSION})
        self.assertTrue(updated.startswith(body))
        self.assertIn("`@sparq-org/sparq` — published v0.4.9", updated)
        self.assertIn("`sparq-rdf` — published v0.4.9", updated)
        self.assertNotIn("0.4.7", updated)
        release = {"tag_name": "v0.4.9", "draft": False, "body": first, "id": 23}
        with mock.patch.object(registry.bot_issues, "api", side_effect=[release, {"body": updated}]) as api:
            registry.report(VERSION, {PYPI: VERSION})
            api.assert_called_with("releases/23", "PATCH", body=updated)
        with mock.patch.object(registry.bot_issues, "api", return_value=release) as api:
            registry.report(VERSION, {PYPI: "0.4.7"})
            api.assert_called_once_with("releases/tags/v0.4.9")


class PackagePlans(Repository):
    def test_compare_with_last_registry_tag_not_the_previous_release(self):
        self.commit("fix: wrapper only", **{"js/src/index.ts": "wrapper v2"})
        self.git("tag", "v0.4.9")
        self.commit("fix: host only", **{"packages/solid-server/src/host.js": "host v2"})
        self.assertTrue(registry.compare(self.repo, NAME, "0.4.10", "0.4.8").publish)
        unchanged = registry.compare(self.repo, NAME, "0.4.10", "0.4.9")
        self.assertEqual((unchanged.version, unchanged.publish), ("0.4.9", False))
        self.assertTrue(registry.compare(self.repo, NAME, "0.4.10", "0.4.9", True).publish)
        self.assertTrue(registry.compare(self.repo, NAME, "0.4.10", None).publish)
        self.assertTrue(registry.compare(self.repo, NAME, "0.4.10", "0.0.1").publish)
        self.assertTrue(registry.compare(self.repo, "unknown", "0.4.10", "0.4.8").publish)
        with mock.patch.object(registry.content, "fingerprints", side_effect=OSError):
            self.assertTrue(registry.compare(self.repo, NAME, "0.4.10", "0.4.8").publish)

    def test_unchanged_registry_release_still_requires_provenance(self):
        with mock.patch.object(proof, "fetch", side_effect=[npm_project("0.4.8"), npm_evidence("0.4.8")]):
            choice = registry.choose_npm(self.repo, NAME, VERSION, SHA)
            self.assertFalse(choice.publish)
            self.assertEqual(choice.version, "0.4.8")
        with (
            mock.patch.object(proof, "fetch", side_effect=[npm_project("0.4.8"), None]),
            self.assertRaises(proof.MissingProof),
        ):
            registry.choose_npm(self.repo, NAME, VERSION, SHA)
        previous = pypi_project()
        previous["info"]["version"] = "0.4.8"
        with mock.patch.object(proof, "fetch", side_effect=[None, previous, pypi_evidence()]):
            self.assertFalse(registry.choose_pypi(self.repo, PYPI, VERSION).publish)

    def test_rerun_skips_published_sibling_and_pins_the_last_available_number(self):
        package = json.loads((self.repo / "js/package.json").read_text())
        sibling = "@sparq-org/solid-server"
        package.update(
            version=VERSION,
            dependencies={sibling: "^0.4.9", "foreign": "0.4.9"},
            optionalDependencies={sibling + "-native-linux-x64": "0.4.9"},
        )
        manifest = self.write("js/package.json", package)
        versions = {NAME: VERSION, sibling: "0.4.7", sibling + "-native-linux-x64": "0.4.5"}
        with (
            mock.patch.object(proof, "fetch", return_value=None),
            mock.patch.object(registry, "output") as output,
        ):
            registry.npm(manifest, VERSION, SHA, versions, False)
            output.assert_called_once_with(publish=True)
        prepacked = json.loads(manifest.read_bytes())
        self.assertEqual(prepacked["dependencies"], {sibling: "0.4.7", "foreign": "0.4.9"})
        self.assertEqual(prepacked["optionalDependencies"][sibling + "-native-linux-x64"], "0.4.5")
        with (
            mock.patch.object(proof, "fetch", side_effect=[npm_project(), npm_evidence()]),
            mock.patch.object(registry, "output") as output,
        ):
            registry.npm(manifest, VERSION, SHA, versions, False)
            output.assert_called_once_with(publish=False)

    def test_setup_and_summary_only_select_changed_packages(self):
        self.commit("fix: wrapper", **{"js/src/index.ts": "updated"})
        output, summary = self.repo / "out", self.repo / "summary"

        def registry_read(url):
            if url == "https://pypi.org/pypi/sparq-rdf/0.4.9/json":
                return None
            if url == "https://pypi.org/pypi/sparq-rdf/json":
                project = pypi_project()
                project["info"]["version"] = "0.4.8"
                return project
            if "/integrity/" in url:
                return pypi_evidence()
            name = "@sparq-org/" + url.split("%2f")[1].split("@")[0]
            if "/attestations/" in url:
                return npm_evidence("0.4.8", name)
            return npm_project("0.4.8", name)

        env = ENV | {"GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": str(summary)}
        with (
            mock.patch.dict(os.environ, env),
            mock.patch.object(registry, "ROOT", self.repo),
            mock.patch.object(proof, "fetch", side_effect=registry_read),
            redirect_stdout(io.StringIO()),
        ):
            self.assertEqual(registry.main(["plan"]), 0)
        values = dict(line.split("=", 1) for line in output.read_text().splitlines())
        self.assertEqual(
            {k: v for k, v in values.items() if k not in ("results", "versions")},
            {"npm": "true", "pypi": "false", "eyereasoner_compat": "false", "solid_server": "false"},
        )
        self.assertEqual(
            json.loads(values["results"]),
            {
                NAME: VERSION,
                PYPI: "0.4.8",
                "@sparq-org/eyereasoner-compat": "0.4.8",
                "@sparq-org/solid-server": "0.4.8",
            },
        )
        self.assertIn("shipped content unchanged since v0.4.8", summary.read_text())
        self.assertIn("shipped content changed since v0.4.8", summary.read_text())

    def test_manual_subset_keeps_unselected_sibling_and_native_versions(self):
        sibling = "@sparq-org/solid-server"
        package = json.loads((self.repo / "js/package.json").read_text())
        package["peerDependencies"] = {sibling: "^0.4.9"}
        self.write("js/package.json", package)
        env = ENV | {
            "PUBLISH_SOLID_SERVER": "false",
            "PUBLISH_EYEREASONER_COMPAT": "false",
            "PUBLISH_PYPI": "false",
            "PUBLISH_UNCHANGED": "true",
        }
        with (
            mock.patch.object(
                proof,
                "fetch",
                side_effect=[None, npm_project("0.4.8", sibling), npm_evidence("0.4.8", sibling)],
            ),
            mock.patch.object(registry, "output") as output,
            mock.patch.object(registry, "summary"),
        ):
            registry.plan(self.repo, VERSION, env)
            self.assertEqual(
                json.loads(output.call_args.kwargs["versions"]), {NAME: VERSION, sibling: "0.4.8"}
            )
        with (
            mock.patch.object(proof, "fetch", return_value=None),
            self.assertRaisesRegex(ValueError, "no published"),
        ):
            registry.plan(self.repo, VERSION, env)

    def test_ghcr_ignores_moving_tags_and_derives_release_note(self):
        tags = ["latest", "0.5", "dev-v0.4.11", "0.4.8", "0.4.2"]
        row = {"metadata": {"container": {"tags": tags}}}
        self.assertEqual(registry.latest_image([row]), "0.4.8")
        self.assertIsNone(registry.latest_image([]))
        self.commit("fix: wrapper only", **{"js/src/index.ts": "updated"})
        with (
            mock.patch.object(registry.bot_issues, "gh", return_value=json.dumps([[row]])),
            mock.patch.object(registry, "output") as output,
            mock.patch.object(registry, "summary"),
        ):
            registry.image(self.repo, VERSION, {"GITHUB_EVENT_NAME": "push"})
            self.assertFalse(output.call_args.kwargs["publish"])
            self.assertIn("sparq-server:0.4.8", output.call_args.kwargs["note"])
            self.commit("fix: server", **{"crates/server/src/lib.rs": "changed"})
            registry.image(self.repo, VERSION, {"GITHUB_EVENT_NAME": "push"})
            self.assertTrue(output.call_args.kwargs["publish"])
            self.assertIn("sparq-server:0.4.9", output.call_args.kwargs["note"])
            registry.image(self.repo, VERSION, {"GITHUB_EVENT_NAME": "workflow_dispatch"})
            self.assertIn("sparq-server:dev-v0.4.9", output.call_args.kwargs["note"])

    def test_native_host_uses_the_exact_versions_that_will_exist(self):
        host = "@sparq-org/solid-server"
        darwin, windows = (host + "-native-" + os for os in ("darwin-arm64", "win32-x64"))
        self.write("native-host.json", {"optionalDependencies": {darwin: VERSION, windows: VERSION}})
        env = ENV | {
            "PUBLISH_SOLID_SERVER_NATIVE": "true",
            "PUBLISH_NPM": "false",
            "PUBLISH_EYEREASONER_COMPAT": "false",
            "PUBLISH_PYPI": "false",
            "RUNNER_TEMP": str(self.repo),
        }
        old = registry.Choice(False, "0.4.8", "unchanged")
        new = registry.Choice(True, VERSION, "changed")
        with (
            mock.patch.object(registry, "choose_npm", side_effect=[old, old, new]),
            mock.patch.object(registry, "npm_project", return_value=npm_project("0.4.8", host)),
            mock.patch.object(registry, "summary"),
            mock.patch.object(registry, "output") as out,
        ):
            registry.plan(self.repo, VERSION, env)
        self.assertTrue(out.call_args.kwargs["solid_server"])
        self.assertEqual(
            json.loads(out.call_args.kwargs["versions"]), {darwin: "0.4.8", windows: VERSION, host: VERSION}
        )

    def test_unreadable_registry_never_skips(self):
        for response in ("not json", "[]", "{}", "[{}]", '[["unexpected"]]'):
            with (
                mock.patch.object(registry.bot_issues, "gh", return_value=response),
                self.assertRaises((ValueError, TypeError)),
            ):
                registry.image(self.repo, VERSION, {"GITHUB_EVENT_NAME": "push"})
        with (
            mock.patch.object(registry, "npm_project", side_effect=OSError),
            mock.patch.object(registry, "output") as output,
            self.assertRaises(OSError),
        ):
            registry.plan(self.repo, VERSION, ENV)
        output.assert_not_called()


if __name__ == "__main__":
    unittest.main()
