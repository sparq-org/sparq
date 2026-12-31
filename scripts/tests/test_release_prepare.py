"""Offline version policy, exact records, and changelog integration tests."""

import io
import json
import sys
import unittest
from contextlib import redirect_stderr, redirect_stdout
from datetime import date
from pathlib import Path
from unittest import mock

sys.path[:0] = [str(Path(__file__).resolve().parents[1]), str(Path(__file__).resolve().parent)]
import release_prepare as prepare
from _release_fixture import HAND, NEXT_PIN, PIN, Repository
from lib import release_files as files


def change(kind, breaking=False, public=True):
    return prepare.Change(kind, "demo", "added", "41", breaking, public)


class PolicyTests(unittest.TestCase):
    def test_semver_pre_one_and_stable(self):
        for old, changes, want in [
            ("0.6.9", [change("feat")], "0.6.10"),
            ("0.6.9", [change("fix", True, False)], "0.6.10"),
            ("0.6.9", [change("fix"), change("docs", True)], "0.7.0"),
            ("1.0.0", [change("perf")], "1.0.1"),
            ("1.0.0", [change("revert"), change("fix")], "1.0.1"),
            ("1.0.0", [change("feat")], "1.1.0"),
            ("1.0.0", [change("feat"), change("fix", True, False)], "2.0.0"),
        ]:
            with self.subTest(want=want):
                self.assertEqual(prepare.next_version(old, changes), want)
        with self.assertRaises(prepare.NoChanges):
            prepare.next_version("0.0.1", [])

    def test_explicit_override_is_a_strict_increase(self):
        for bad in ("0.2.3", "0.1.30", "0.2.4-rc1", "v1.0.0", "1.2", "1.2.3\n", "01.0.0"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                prepare.next_version("0.2.3", [change("fix")], bad)
        self.assertEqual(prepare.next_version("0.2.3", [change("fix")], "1.0.0"), "1.0.0")

    def test_guest_requires_exact_fields_sizes_types_and_unsigned_ranges(self):
        data = json.dumps(NEXT_PIN).encode()
        self.assertEqual(files.checked_pin(data), files.formatted(NEXT_PIN))
        for bad in (
            {},
            [],
            {**NEXT_PIN, "extra": True},
            {**NEXT_PIN, "image_id": [0] * 9},
            {**NEXT_PIN, "sha256": [0] * 31},
            {**NEXT_PIN, "sha256": [True] * 32},
            {**NEXT_PIN, "sha256": [256] * 32},
            {**NEXT_PIN, "sha256": "A" * 32},
            {**NEXT_PIN, "image_id": [-1] * 8},
            {**NEXT_PIN, "image_id": [2**32] * 8},
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                files.checked_pin(json.dumps(bad).encode())
        with self.assertRaisesRegex(ValueError, "duplicate"):
            files.checked_pin(b'{"sha256":[],' + data[1:])

    def test_changelog_requires_unique_heading_and_compare_link(self):
        for malformed in (
            "",
            "## [Unreleased]\n",
            "## [Unreleased]\n## [Unreleased]\n",
            "## [Unreleased]\n## [0.0.1]\n",
        ):
            with self.assertRaisesRegex(ValueError, "CHANGELOG.md"):
                prepare.changelog(malformed, "v0.0.1", "0.0.2", date(2020, 3, 1), [])


class LateEntryTests(unittest.TestCase):
    TAGGED = (
        "## [Unreleased]\n\n## [0.2.0] - 2024-01-01\n\n### Added\n\n- one\n  more\n- two\n\n"
        "### Changed\n\n- three\n\n## [0.1.0] - 2023-01-01\n\n- zero\n"
    )

    def late(self, text):
        return prepare.reclaim_late_entries(text, self.TAGGED, "0.2.0")

    def test_nothing_changes_without_a_late_entry(self):
        self.assertEqual(self.late(self.TAGGED), self.TAGGED)
        corrected = self.TAGGED.replace("- two", "- 2")
        self.assertEqual(self.late(corrected), corrected)
        self.assertEqual(prepare.reclaim_late_entries(self.TAGGED, self.TAGGED, "0.3.0"), self.TAGGED)

    def test_the_tagged_section_is_restored_and_subheadings_are_kept(self):
        text = self.TAGGED.replace("- two\n", "- new\n\n  lines\n\n- two\n").replace("- three\n", "- three\n- new\n")
        text = text.replace("## [Unreleased]\n", "## [Unreleased]\n\n### Added\n\n- own\n\n### Fixed\n\n- bug\n")
        moved = self.late(text)
        pending, released = moved.split("## [0.2.0]")
        self.assertEqual(released.replace("\n\n", "\n"), self.TAGGED.split("## [0.2.0]")[1].replace("\n\n", "\n"))
        self.assertEqual(
            pending,
            "## [Unreleased]\n\n### Added\n\n- own\n\n- new\n\n  lines\n\n### Fixed\n\n- bug\n\n"
            "### Changed\n\n- new\n\n",
        )
        self.assertEqual(self.late(moved), moved)


class PrepareTests(Repository):
    def cli(self, *args):
        out, err = io.StringIO(), io.StringIO()
        with redirect_stderr(err), redirect_stdout(out):
            code = prepare.main(["--repo-root", str(self.repo), *args])
        return code, out.getvalue(), err.getvalue()

    def test_nothing_has_a_distinct_exit_and_does_not_write(self):
        code, out, _ = self.cli()
        self.assertEqual(code, 3)
        self.assertIn("Nothing releasable", out)
        self.assertEqual(self.git("status", "--porcelain"), "")
        self.assertEqual(self.cli("--version", "0.4.7")[0], 1)

    def test_full_bump_is_idempotent_escapes_markdown_and_preserves_prose(self):
        self.commit(
            "fix(src): @user **click** [x](https://test/) <img> (#123)", **{"js/src/index.ts": "change"}
        )
        self.commit(
            "refactor(core): change behaviour (#42)\n\nBREAKING CHANGE: different",
            **{"crates/engine/src/lib.rs": "new"},
        )
        self.commit("feat(docs)!: docs only (#999)", **{"docs/hello.md": "docs"})
        self.commit("perf: make it faster (#55)", **{"crates/server/src/lib.rs": "faster"})
        code, out, err = self.cli("--date", "2024-02-29")
        self.assertEqual(code, 0, err)
        self.assertIn("0.4.8 -> 0.5.0, 3 changes", out)
        log = (self.repo / "CHANGELOG.md").read_text()
        self.assertIn("## [Unreleased]\n\n## [0.5.0] - 2024-02-29\n" + HAND, log)
        self.assertIn("### Merged changes\n\n- **BREAKING** refactor(core): change behaviour (#42)", log)
        self.assertIn("- perf: make it faster (#55)", log)
        self.assertIn(r"fix(src): \*\*click\*\* \[x\]\(https\:\/\/test\/\) \<img\> (#123)", log)
        self.assertNotIn("@user", log)
        self.assertNotIn("#999", log)
        self.assertIn("[Unreleased]: https://example.org/project/compare/v0.5.0...HEAD", log)
        self.assertIn("[0.5.0]: https://example.org/project/compare/v0.4.8...v0.5.0", log)
        self.assertTrue(
            (self.repo / "docs/release.md")
            .read_text()
            .endswith("### v0.4.8\n\nPreserve this past release.\n")
        )
        first = self.git("diff", "--binary")
        self.assertEqual(self.cli("--date", "2024-02-29")[0], 0)
        self.assertEqual(first, self.git("diff", "--binary"))
        self.assertIn(
            'version = "0.5.0" # preserve this 0.4.8 comment', (self.repo / "Cargo.toml").read_text()
        )
        self.assertIn("unrelated@0.4.8", (self.repo / "README.md").read_text())

    def test_an_entry_merged_under_the_last_version_moves_to_the_next(self):
        tagged = (self.repo / "CHANGELOG.md").read_text()
        late = "### Fixed\n\n- **demo:** landed after the tag,\n  on two lines (#43).\n\n"
        text = tagged.replace("History\n", late + "History.\n")
        self.commit("fix: late (#43)", **{"crates/server/src/lib.rs": "late", "CHANGELOG.md": text})
        code, _, err = self.cli("--date", "2024-02-29")
        self.assertEqual(code, 0, err)
        log = (self.repo / "CHANGELOG.md").read_text()
        self.assertIn("## [0.4.9] - 2024-02-29\n" + HAND.rstrip("\n") + "\n\n" + late, log)
        self.assertIn("## [0.4.8] - 2020-01-01\n\nHistory.\n\n[Unreleased]", log)
        self.assertEqual(log.count("landed after the tag"), 1)

    def test_an_entry_merged_under_an_older_version_moves_to_the_next(self):
        log = self.repo / "CHANGELOG.md"
        text = log.read_text().replace("[Unreleased]: ", "## [0.4.6] - 2024-01-01\n\n### Fixed\n\n- old\n\n[Unreleased]: ", 1)
        self.commit("docs: an older version", **{"CHANGELOG.md": text})
        self.git("tag", "-f", "v0.4.8")
        self.commit("fix: late (#5)", **{"crates/engine/src/lib.rs": "fixed",
                                         "CHANGELOG.md": text.replace("- old\n", "- old\n- late\n")})
        self.assertEqual(self.cli("--date", "2024-02-29")[0], 0)
        pending, released = log.read_text().split("## [0.4.6]")
        self.assertEqual((pending.count("- late\n"), released.count("- late\n")), (1, 0))

    def test_entries_in_files_of_their_own_are_released_once(self):
        self.commit("docs: old entry", **{"changelog/old.md": "### Added\n\n- old\n", "changelog/README.md": "x"})
        self.git("tag", "-f", "v0.4.8")
        entry = "### Fixed\n\n- a crash,\n  see [this](../docs/x.md)\n- both\n\n### Added\n\n- a flag\n"
        text = (self.repo / "CHANGELOG.md").read_text().replace(HAND, HAND + "- both\n\n")
        self.commit("fix: new (#43)", **{
            "crates/server/src/lib.rs": "new", "changelog/new.md": entry, "CHANGELOG.md": text,
            "changelog/README.md": "### Added\n\n- not an entry\n"})
        code, _, err = self.cli("--date", "2024-02-29")
        self.assertEqual(code, 0, err)
        log = (self.repo / "CHANGELOG.md").read_text()
        self.assertIn("## [0.4.9] - 2024-02-29\n" + HAND.rstrip("\n") + "\n\n- both\n\n- a flag\n\n"
                      "### Fixed\n\n- a crash,\n  see [this](docs/x.md)\n\n### Merged changes", log)
        self.assertNotIn("old", log)
        self.assertNotIn("not an entry", log)
        self.assertEqual(self.git("status", "--porcelain", "changelog"), "", "the files stay")

    def test_private_breaking_and_untagged_version_use_the_workspace_floor(self):
        self.commit("fix(server)!: private implementation", **{"crates/server/src/lib.rs": "changed"})
        plan = prepare.prepare(self.repo)
        self.assertEqual(plan.version, "0.4.9")
        self.assertTrue(plan.changes[0].breaking)
        self.assertFalse(plan.changes[0].public)
        self.commit("chore(release): version without a tag", **plan.files)
        self.assertEqual(prepare.prepare(self.repo).version, "0.4.10")

    def test_ignore_nonancestor_prerelease_and_crate_tags(self):
        self.git("checkout", "-q", "-b", "other")
        self.commit("feat!: divergent branch", **{"crates/engine/src/lib.rs": "other"})
        self.git("tag", "v9.0.0")
        self.git("checkout", "-q", "main")
        self.commit("revert: use older wrapper (#201)", **{"js/src/index.ts": "old"})
        self.git("tag", "v0.4.9-rc1")
        self.git("tag", "engine-v4.0.0")
        plan = prepare.prepare(self.repo, version="0.6.0")
        self.assertEqual((plan.tag, plan.version), ("v0.4.8", "0.6.0"))
        self.assertEqual([c.pr for c in plan.changes], ["201"])

    def test_merge_uses_first_parent_and_the_combined_diff(self):
        self.git("checkout", "-q", "-b", "topic")
        self.commit("fix!: not the merged subject", **{"js/src/index.ts": "topic"})
        self.git("checkout", "-q", "main")
        self.git("merge", "--no-ff", "--quiet", "topic", "-m", "fix: merged wrapper (#80)")
        plan = prepare.prepare(self.repo)
        self.assertEqual([(c.kind, c.subject, c.pr) for c in plan.changes], [("fix", "merged wrapper", "80")])
        self.assertEqual(plan.version, "0.4.9")

    def test_records_are_structural_in_every_lock_and_manifest(self):
        pkg = json.loads((self.repo / "js/package.json").read_text())
        pkg["optionalDependencies"] = {
            "@sparq-org/solid-server-native-test": "0.4.8",
            "@sparq-org/solid-server": "^0.4.8",
            "outsider": "0.4.8",
        }
        lock = (self.repo / "Cargo.lock").read_text()
        lock += '[[package]]\nname="engine"\nversion="0.4.8"\nsource="registry+elsewhere"\n'
        self.commit(
            "fix: records",
            **{
                "js/package.json": json.dumps(pkg),
                "other/Cargo.lock": lock,
                "crates/engine/src/lib.rs": "updated",
            },
        )
        # A locked external dependency in this same table has exactly the old number.
        plan = prepare.prepare(self.repo)
        for path in ("Cargo.lock", "other/Cargo.lock"):
            self.assertIn(b'"engine 0.4.9"', plan.files[path])
            self.assertIn(b'name = "third"\nversion = "0.4.8"', plan.files[path])
        self.assertIn(b'name="engine"\nversion="0.4.8"\nsource=', plan.files["other/Cargo.lock"])
        self.assertIn(b'third = "0.4.8"', plan.files["crates/web/Cargo.toml"])
        self.assertNotIn("vendor/codec/Cargo.toml", plan.files)
        self.assertNotIn("js/unrelated/package.json", plan.files)
        bumped = json.loads(plan.files["js/package.json"])
        self.assertEqual(
            bumped["optionalDependencies"],
            {
                "@sparq-org/solid-server-native-test": "0.4.9",
                "@sparq-org/solid-server": "^0.4.9",
                "outsider": "0.4.8",
            },
        )
        lock = json.loads(plan.files["package-lock.json"])["packages"]
        self.assertEqual(lock[""]["version"], "0.4.8")
        self.assertEqual(lock["js"]["version"], "0.4.9")

    def test_escaped_stale_record_is_refused_with_the_path_before_writing(self):
        self.commit(
            "fix: new wrapper",
            **{"js/src/index.ts": "build", **self.edit("js/package.json", "0.4.8", r"0.4.\u0038")},
        )
        code, _, err = self.cli()
        self.assertEqual(code, 1)
        self.assertIn("js/package.json", err)
        self.assertIn("stale", err)
        self.assertEqual(self.git("status", "--porcelain"), "")

    def test_registry_owned_lock_edges_stay_at_their_resolved_versions(self):
        lock = json.loads((self.repo / "package-lock.json").read_text())
        lock["packages"]["node_modules/third"] = {
            "version": "0.4.8",
            "dependencies": {"@sparq-org/sparq": "0.4.8"},
        }
        registry = (
            '[[package]]\nname = "only-registry"\nversion = "1.2.3"\n'
            'dependencies = ["engine 0.4.8"]\n'
            '[[package]]\nname = "engine"\nversion = "0.4.8"\nsource = "registry+external"\n'
        )
        mixed = (self.repo / "Cargo.lock").read_text() + registry.replace("0.4.8", "0.3.2")
        self.commit(
            "fix: client",
            **{
                "js/src/index.ts": "updated",
                "package-lock.json": lock,
                "external/Cargo.lock": registry,
                "mixed/Cargo.lock": mixed,
            },
        )
        plan = prepare.prepare(self.repo)
        self.assertNotIn("external/Cargo.lock", plan.files)
        self.assertIn(b'"engine 0.4.9"', plan.files["mixed/Cargo.lock"])
        self.assertIn(b'"engine 0.3.2"', plan.files["mixed/Cargo.lock"])
        actual = json.loads(plan.files["package-lock.json"])["packages"]
        self.assertEqual(actual["node_modules/third"], lock["packages"]["node_modules/third"])

    def test_output_audit_detects_a_whole_lock_the_writer_missed(self):
        self.commit("fix: ship", **{"crates/engine/src/lib.rs": "new"})
        edit = files.update_records

        def skip_lock(path, original, inputs, version):
            if path == "Cargo.lock":
                return original
            return edit(path, original, inputs, version)

        with mock.patch.object(files, "update_records", skip_lock):
            code, _, err = self.cli()
        self.assertEqual(code, 1)
        self.assertIn("Cargo.lock: stale first-party record", err)
        self.assertEqual(self.git("status", "--porcelain"), "")

    def test_workspace_protocol_and_independent_prerelease_are_distinct(self):
        pkg = json.loads((self.repo / "js/package.json").read_text())
        pkg["dependencies"] = {
            "@sparq-org/solid-server": "workspace:^0.4.8",
            "@sparq-org/eyereasoner-compat": "0.4.8-sparq123",
        }
        self.commit("fix: runtime dependency", **{"js/package.json": pkg})
        target = prepare.prepare(self.repo)
        self.assertEqual(
            json.loads(target.files["js/package.json"])["dependencies"],
            {
                "@sparq-org/solid-server": "workspace:^0.4.9",
                "@sparq-org/eyereasoner-compat": "0.4.8-sparq123",
            },
        )

    def test_bad_manifest_and_pin_report_the_file(self):
        self.commit("fix: invalid manifest", **{"js/package.json": "{"})
        code, _, error = self.cli()
        self.assertEqual(code, 1)
        self.assertIn("js/package.json", error)
        code, _, error = self.cli("--pin", str(self.write("bad-pin", "{")))
        self.assertEqual(code, 1)
        self.assertIn(files.PIN, error)

    def test_unrelated_dirty_files_survive_and_conflicting_ones_stop_install(self):
        self.commit("fix: engine", **{"crates/engine/src/lib.rs": "edited"})
        self.write("CHANGELOG.md", "local")
        self.write("notes", "unrelated")
        code, _, err = self.cli()
        self.assertEqual(code, 1)
        self.assertIn("CHANGELOG.md", err)
        self.assertEqual((self.repo / "CHANGELOG.md").read_text(), "local")
        self.assertEqual((self.repo / "notes").read_text(), "unrelated")
        self.assertEqual(self.git("diff", "--name-only"), "CHANGELOG.md")

    def test_pin_is_standalone_and_atomic_on_invalid_input(self):
        pin = self.write("export.json", NEXT_PIN)
        with mock.patch.object(prepare, "prepare", side_effect=AssertionError("no version step")):
            self.assertEqual(self.cli("--pin", str(pin))[0], 0)
        self.assertEqual(self.git("diff", "--name-only"), PIN)
        self.write("export.json", {"sha256": []})
        self.assertEqual(self.cli("--pin", str(pin))[0], 1)
        self.assertEqual(json.loads((self.repo / PIN).read_bytes()), NEXT_PIN)


if __name__ == "__main__":
    unittest.main()
