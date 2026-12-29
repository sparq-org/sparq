#!/usr/bin/env python3
# sq-6vshe.15 — INSPECTION test for the merge-queue cache/artifact
# posture (research/ci-mergequeue-speedup-2026-07.md §3.2, lever 2 of the CI
# structural-speedup program sq-6vshe; extends sq-6vshe.5, which owns key schema
# and backend sizing).
#
# WHY a test at all: both properties this bead establishes are single YAML lines
# that are invisible when absent. Nothing goes red if a future edit drops them —
# CI just silently gets slower and the shared cache budget silently churns again.
# So the two lines are PINNED here, structurally, over every workflow: even a nightly
# lane can be dispatched on a branch (#5166):
#
#   1. CACHE-SAVE DISCIPLINE. Every `Swatinem/rust-cache` step must carry
#      `save-if: ${{ github.ref == 'refs/heads/main' }}` (extended from
#      merge_group lanes to every lane by #6135 and #5166).
#      A save from a merge-queue entry is DEAD ON ARRIVAL: Actions cache scoping
#      makes an entry written from `refs/heads/gh-readonly-queue/<base>/pr-<N>-<sha>`
#      visible to that ref alone, and GitHub deletes that ref as soon as the entry
#      merges or is ejected — nothing can ever restore it, so the save is pure
#      post-step wall-clock on the queue's critical path. Branch-scoped saves also
#      churn the repo's shared 10 GB Actions-cache budget and LRU-evict the
#      main-scoped entries that every branch actually restores. This is sq-3sbrr's
#      doctrine, already live in feature-matrix.yml and the wasm lanes; sq-6vshe.15
#      closed the remaining gap (ci.yml's 20 cache steps + vectorized-feature-off).
#      RESTORE is deliberately untouched — `save-if` gates saving only, and queue
#      refs branch off main and read main's entry, which is where the hit comes from.
#
#   2. ARTIFACT DIET. The `nextest-archive` upload must set `compression-level: 0`.
#      `nextest.tar.zst` is already zstd-compressed; upload-artifact's default
#      DEFLATE-6 zip pass re-compresses incompressible bytes for a ~0 size delta,
#      burning CPU on the one job every test shard is blocked on. Level 0 stores the
#      file as-is. The test also pins the ARCHIVE CONTENT-PARITY contract the diet
#      must never break: the uploaded `path:` is exactly the file `cargo nextest
#      archive --archive-file` writes, and the artifact `name:` is the one the test
#      shards download — so the shards keep receiving the same byte-identical
#      archive, and the nextest test set is unchanged.
#
# Deliberately NOT asserted: sccache. Bead item 3 (an sccache/GHA-backend A/B on
# build-archive) is measure-first with a >=60 s median-win adoption bar, and no such
# measurement has been taken — so nothing about sccache is wired, claimed, or pinned
# here, and no verdict on it should be inferred from this file's silence.
#
# Hermetic: stdlib only (no PyYAML, no network, no gh) so it runs anywhere.
# (The file keeps its historical name; it now covers every lane.)
# Run:  python3 scripts/tests/test_mergequeue_cache_posture.py

from __future__ import annotations

import re
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
WORKFLOWS = REPO_ROOT / ".github" / "workflows"
ACTIONS = REPO_ROOT / ".github" / "actions"
CI_YML = WORKFLOWS / "ci.yml"

RUST_CACHE = "Swatinem/rust-cache@"
SAVE_IF_KEY = "save-if:"
# The canonical guard. Bare `false` would ALSO stop the queue-ref saves — and would
# stop main from ever seeding a cache, so every job would restore nothing forever.
# The value is pinned exactly for that reason.
SAVE_IF_VALUE = "${{ github.ref == 'refs/heads/main' }}"

NEXTEST_ARCHIVE_ARTIFACT = "nextest-archive"
UPLOAD_ARTIFACT = "actions/upload-artifact@"
DOWNLOAD_ARTIFACT = "actions/download-artifact@"

_ARCHIVE_FILE_ARG = re.compile(r"--archive-file\s+(\S+)")


# --------------------------------------------------------------------------- #
# Minimal structural helpers. PyYAML would flatten the comments these workflows
# carry and is not installed in every environment, so we walk lines instead.
# --------------------------------------------------------------------------- #
def _lines(path: Path) -> list[str]:
    return path.read_text().split("\n")


def _is_comment(line: str) -> bool:
    return line.lstrip().startswith("#")


def step_body(lines: list[str], start: int) -> list[str]:
    """The lines of the `steps:` list item whose first line is `lines[start]`."""
    step_indent = len(lines[start]) - len(lines[start].lstrip())
    if not lines[start].lstrip().startswith("- "):
        step_indent -= 2  # A uses: property following a - name: item.
    i = start + 1
    while i < len(lines):
        line = lines[i]
        if not line.strip():
            i += 1
            continue
        indent = len(line) - len(line.lstrip())
        if indent <= step_indent:
            break
        i += 1
    return lines[start:i]


def steps_using(lines: list[str], marker: str) -> list[tuple[int, list[str]]]:
    """Every step whose `uses:` names `marker`, as (0-based line index, body)."""
    return [
        (i, step_body(lines, i))
        for i, l in enumerate(lines)
        if marker in l and "uses:" in l
    ]


def with_value(body: list[str], key: str) -> str | None:
    """The value of `key` inside the step's `with:` mapping, or None."""
    for line in body:
        stripped = line.strip()
        if _is_comment(line):
            continue
        if stripped.startswith(key):
            return stripped[len(key) :].strip()
    return None


def definitions_with_rust_cache() -> list[Path]:
    """Every workflow and local composite action that uses rust-cache."""
    return sorted(
        p
        for p in [*WORKFLOWS.glob("*.y*ml"), *ACTIONS.glob("**/action.y*ml")]
        if RUST_CACHE in p.read_text()
    )


class TestParserNonVacuity(unittest.TestCase):
    """The assertions below iterate over discovered sets. If discovery silently
    returns nothing, every other test in this file passes while checking NOTHING.
    Pin the discovery itself."""

    def test_known_lanes_are_discovered(self) -> None:
        names = [str(p.relative_to(REPO_ROOT / ".github")) for p in definitions_with_rust_cache()]
        for lane in ("workflows/ci.yml", "workflows/asan.yml", "actions/zk-exact-setup/action.yml"):
            self.assertIn(lane, names)

    def test_step_walker_finds_every_rust_cache_step(self) -> None:
        for path in definitions_with_rust_cache():
            text = path.read_text()
            found = steps_using(text.split("\n"), RUST_CACHE)
            self.assertEqual(
                len(found),
                text.count(RUST_CACHE),
                f"{path}: the step walker saw {len(found)} rust-cache steps but the "
                f"file names the action {text.count(RUST_CACHE)} times — a step shape the "
                "walker does not understand would be silently unchecked.",
            )


class TestCacheSaveDiscipline(unittest.TestCase):
    def test_every_rust_cache_step_saves_on_main_only(self) -> None:
        for path in definitions_with_rust_cache():
            for idx, body in steps_using(_lines(path), RUST_CACHE):
                self.assertEqual(
                    with_value(body, SAVE_IF_KEY),
                    SAVE_IF_VALUE,
                    f"{path}:{idx + 1}: `save-if` must be exactly `{SAVE_IF_VALUE}`. "
                    "Without it a branch-scoped save, unreachable from main, churns the "
                    "shared cache budget (sq-3sbrr). A bare `false` also stops main from "
                    "ever SEEDING a cache; a wider condition lets the dead save back in.",
                )

    def test_restore_is_never_disabled(self) -> None:
        # `save-if` gates SAVING only — the whole design depends on queue refs and PR
        # heads still RESTORING main's entry. `lookup-only` would break that silently
        # (a cache "hit" that unpacks nothing).
        for path in definitions_with_rust_cache():
            for idx, body in steps_using(_lines(path), RUST_CACHE):
                self.assertIsNone(
                    with_value(body, "lookup-only:"),
                    f"{path}:{idx + 1}: rust-cache `lookup-only` would disable RESTORE; "
                    "sq-6vshe.15 restricts SAVING only.",
                )


def _ci_cache_steps_by_job() -> list[tuple[str, int, list[str]]]:
    """(job id, 0-based line, body) for every rust-cache step in ci.yml."""
    lines = _lines(CI_YML)
    out = []
    for idx, body in steps_using(lines, RUST_CACHE):
        job = None
        for j in range(idx, -1, -1):
            m = re.match(r"^  ([A-Za-z0-9_-]+):\s*$", lines[j])
            if m:
                job = m.group(1)
                break
        out.append((job, idx, body))
    return out


class TestCiCacheKeys(unittest.TestCase):
    """#5213/#5214 (ported from closed PRs #6195/#6220): every rust-cache step in ci.yml
    names an explicit `shared-key`. `key:` alone still gets the job id appended, so it
    is rename-fragile and can never be restored by another job."""

    CONFORMANCE_SUITE = {
        "geo-conformance", "solid-conformance", "odrl-conformance",
        "text-oracle", "rsp-oracle", "jsonld-conformance",
    }

    def test_every_ci_cache_step_declares_shared_key(self) -> None:
        steps = _ci_cache_steps_by_job()
        self.assertTrue(steps, "no rust-cache steps found in ci.yml; re-point this test")
        for job, idx, body in steps:
            self.assertIsNotNone(
                with_value(body, "shared-key:"),
                f"ci.yml:{idx + 1} ({job}): rust-cache step without an explicit `shared-key`.",
            )
            self.assertIsNone(
                with_value(body, "key:"),
                f"ci.yml:{idx + 1} ({job}): use `shared-key`, not `key` — `key` still "
                "appends the job id, so no other job can restore the entry.",
            )

    def test_conformance_suite_membership(self) -> None:
        members = {
            job for job, _, body in _ci_cache_steps_by_job()
            if with_value(body, "shared-key:") == "conformance-suite"
        }
        self.assertEqual(members, self.CONFORMANCE_SUITE)

    def test_coverage_engine_run_and_merge_share_one_key(self) -> None:
        keys = {
            job: with_value(body, "shared-key:")
            for job, _, body in _ci_cache_steps_by_job()
            if job in ("coverage-engine-run", "coverage-engine-merge")
        }
        self.assertEqual(set(keys), {"coverage-engine-run", "coverage-engine-merge"})
        self.assertEqual(len(set(keys.values())), 1, f"keys differ: {keys}")


class TestNextestArchiveDiet(unittest.TestCase):
    def _upload_step(self) -> list[str]:
        lines = _lines(CI_YML)
        for idx, body in steps_using(lines, UPLOAD_ARTIFACT):
            if with_value(body, "name:") == NEXTEST_ARCHIVE_ARTIFACT:
                return body
        self.fail(
            f"ci.yml has no upload-artifact step named `{NEXTEST_ARCHIVE_ARTIFACT}` — "
            "the build-once contract (sq-vyxy) is gone or renamed; re-point this test."
        )

    def test_upload_does_not_recompress_the_zstd_archive(self) -> None:
        self.assertEqual(
            with_value(self._upload_step(), "compression-level:"),
            "0",
            "the nextest archive is already zstd-compressed, so upload-artifact's default "
            "DEFLATE-6 pass costs CPU on the merge-queue critical path for a ~0 size delta. "
            "Set `compression-level: 0` (sq-6vshe.15 lever 1).",
        )

    def test_uploaded_path_is_the_file_nextest_archive_writes(self) -> None:
        # Content parity, half 1: the diet must never change WHICH file ships.
        text = CI_YML.read_text()
        archive_files = set(_ARCHIVE_FILE_ARG.findall(text))
        self.assertTrue(
            archive_files,
            "ci.yml no longer passes `--archive-file` to cargo nextest; re-point this test.",
        )
        path = with_value(self._upload_step(), "path:")
        self.assertIn(
            path,
            archive_files,
            f"the uploaded path {path!r} is not one of the `--archive-file` targets "
            f"{sorted(archive_files)} — the shards would download something other than "
            "the archive that was just built.",
        )

    def test_the_test_shards_download_the_same_artifact_name(self) -> None:
        # Content parity, half 2: producer and consumers must agree on the name.
        lines = _lines(CI_YML)
        consumers = [
            idx
            for idx, body in steps_using(lines, DOWNLOAD_ARTIFACT)
            if with_value(body, "name:") == NEXTEST_ARCHIVE_ARTIFACT
        ]
        self.assertTrue(
            consumers,
            f"nothing in ci.yml downloads `{NEXTEST_ARCHIVE_ARTIFACT}` — the build-once "
            "archive would be uploaded and never consumed.",
        )


class TestSuiteIsWiredIntoCi(unittest.TestCase):
    """A structural test that never runs is a comment. Pin its own call site."""

    def test_docs_quality_invokes_this_suite(self) -> None:
        dq = (WORKFLOWS / "docs-quality.yml").read_text()
        self.assertIn(
            "scripts/tests/test_mergequeue_cache_posture.py",
            dq,
            "this suite must be invoked by docs-quality.yml or it silently stops gating.",
        )


if __name__ == "__main__":
    unittest.main(verbosity=2)
