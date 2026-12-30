#!/usr/bin/env python3
"""ci/dependabot-hold.toml names what there is, and leaves out nothing that a proof computes with.

The merge queue merges a green Dependabot pull request that this list does not hold
(scripts/merge/dependabot.py, whose own tests are in test_merge_queue.py). So a misspelt name, a new
publishing job or a new curve crate must fail here, not slip past.

Standard library and PyYAML, no network, no Cargo.
"""
from __future__ import annotations

import copy
from fnmatch import fnmatchcase
from pathlib import Path
import re
import subprocess
import sys
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts"), str(ROOT / "scripts/merge"), str(ROOT / "scripts/tests")]
import dependabot  # noqa: E402
import side_checks  # noqa: E402
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()
HOLD = tomllib.loads((ROOT / dependabot.HOLD).read_text(encoding="utf-8"))
TRACKED = subprocess.run(["git", "ls-files", "-z"], cwd=ROOT, check=True, capture_output=True,
                         text=True).stdout.split("\0")[:-1]
#: Every job of these is held, since a build that signs nothing still makes what is published.
PUBLISHING = tuple(f".github/workflows/{name}.yml" for name in (
    "release", "publish", "dist", "release-plz", "release-train", "lws-container"))
#: What a job elsewhere may write when its pins are held. Comments and reports are not in it.
WRITES = {"actions", "contents", "deployments", "id-token", "packages", "pages"}


def workflow(path: str) -> dict:
    return yaml.safe_load((ROOT / path).read_text(encoding="utf-8"))


def matching(name: str, patterns) -> list[str]:
    return [p for p in patterns if fnmatchcase(name, p)]


def groups(ecosystem: str) -> list[tuple[str, list[str]]]:
    """The groups of the first entry for `ecosystem`. A dependency goes to the first that matches."""
    document = workflow(".github/dependabot.yml")
    entry = next(e for e in document["updates"] if e["package-ecosystem"] == ecosystem)
    return [(name, sorted(group.get("patterns", []))) for name, group in entry["groups"].items()]


def names(table: str) -> list[str]:
    return [name for entry in HOLD[table] for name in entry["names"]]


def manifests() -> dict[str, dict]:
    """The manifests of the crates in `proof_crates`, by the name of the crate."""
    found = [tomllib.loads((ROOT / path).read_text(encoding="utf-8")) for path in TRACKED
             if re.fullmatch(r"crates/[^/]+/Cargo\.toml", path)]
    return {m["package"]["name"]: m for m in found
            if matching(m["package"]["name"], HOLD["proof_crates"])}


def unlisted(crates: dict[str, dict], shared: dict) -> list[str]:
    """The direct dependencies from elsewhere that the hold list says nothing about. Those of
    the tests compute no proof."""
    known = [*names("always"), *HOLD["helpers"]]
    problems = []
    for crate, manifest in crates.items():
        for table in (manifest, *manifest.get("target", {}).values()):
            for key in ("dependencies", "build-dependencies"):
                for name, spec in table.get(key, {}).items():
                    spec = spec if isinstance(spec, dict) else {}
                    if spec.get("workspace"):
                        inherited = shared[name]
                        spec = {**(inherited if isinstance(inherited, dict) else {}), **spec}
                    name = spec.get("package", name)
                    if "path" not in spec and not matching(name, known):
                        problems.append(f"{crate} uses {name}: add it to `always` in "
                                        f"{dependabot.HOLD}, or to `helpers` if no proof or key "
                                        "is computed with it")
    return problems


class Form(unittest.TestCase):
    def test_every_entry_has_what_it_needs_and_a_reason(self):
        self.assertEqual(set(HOLD), {"proof_crates", "helpers", "paths", "pins", "always", "breaking"})
        self.assertEqual(set(HOLD["pins"]), {"reason", "jobs"})
        for table, key in (("paths", "path"), ("always", "names"), ("breaking", "names")):
            self.assertTrue(HOLD[table])
            for entry in HOLD[table]:
                with self.subTest(table=table, entry=entry[key]):
                    self.assertEqual(set(entry), {key, "reason"})
                    self.assertTrue(entry[key])
        for entry in (*HOLD["paths"], HOLD["pins"], *HOLD["always"], *HOLD["breaking"]):
            # It is printed in one line, in brackets.
            self.assertRegex(entry["reason"], r"\A[^\n;()]{8,}\Z")

    def test_no_name_stands_twice(self):
        # `always` already covers the breaking versions. A helper is held by neither.
        listed = [*names("always"), *names("breaking"), *HOLD["helpers"]]
        self.assertEqual(sorted({n for n in listed if listed.count(n) > 1}), [])
        self.assertEqual([n for n in names("breaking") if matching(n, names("always"))], [])
        self.assertEqual([n for n in HOLD["helpers"] if matching(n, names("always"))], [])


class WhatThereIs(unittest.TestCase):
    def test_every_path_holds_a_file(self):
        for entry in HOLD["paths"]:
            with self.subTest(entry["path"]):
                self.assertTrue(entry["path"].endswith("/"))
                self.assertTrue([p for p in TRACKED if p.startswith(entry["path"])])

    def test_the_paths_that_a_verifier_or_a_registry_pins_are_there(self):
        self.assertLessEqual({"zk/", "proof-methods/", "js/zk-query/", "js/zk-result/", "deploy/"},
                             {entry["path"] for entry in HOLD["paths"]})

    def test_every_package_is_in_a_lock(self):
        locked: set[str] = set()
        for path in TRACKED:
            if path.endswith("/Cargo.lock") or path == "Cargo.lock":
                # With the crates that have no source, because `[patch]` replaces them by a copy in
                # vendor/. Their names stay held for the day when the patch goes.
                uses = dependabot.cargo_lock((ROOT / path).read_text(encoding="utf-8"))[1]
                locked |= {name for name, _, _ in uses}
            elif path.endswith("package-lock.json"):
                locked |= dependabot.npm_lock((ROOT / path).read_text(encoding="utf-8")).keys()
        for name in (*names("always"), *names("breaking"), *HOLD["helpers"]):
            with self.subTest(name):
                self.assertTrue(any(fnmatchcase(package, name) for package in locked))

    def test_the_held_crates_have_a_group_of_their_own(self):
        """Otherwise one of them would hold every other crate of the week."""
        npm = {name for name in names("always") if name.startswith("@")}
        self.assertEqual(groups("cargo")[0],
                         ("cargo-held", sorted({*names("always"), *names("breaking")} - npm)))

    def test_every_proof_crate_is_there(self):
        for pattern in HOLD["proof_crates"]:
            with self.subTest(pattern):
                self.assertTrue([name for name in manifests() if fnmatchcase(name, pattern)])


class ProofDependencies(unittest.TestCase):
    SHARED = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"].get(
        "dependencies", {})

    def test_every_direct_dependency_is_held_or_a_known_helper(self):
        self.assertEqual(unlisted(manifests(), self.SHARED), [])

    def test_a_new_curve_crate_is_noticed_wherever_it_is_written(self):
        crates = manifests()
        for crate in crates:
            for change in (
                    lambda m: m.setdefault("dependencies", {}).update(jubjub="0.10"),
                    lambda m: m.setdefault("build-dependencies", {}).update(jubjub="0.10"),
                    lambda m: m.setdefault("dependencies", {}).update(
                        curve={"package": "jubjub", "version": "0.10", "optional": True}),
                    lambda m: m.setdefault("dependencies", {}).update(jubjub={"workspace": True}),
                    lambda m: m.setdefault("target", {}).setdefault("cfg(unix)", {}).setdefault(
                        "dependencies", {}).update(jubjub="0.10")):
                changed = copy.deepcopy(crates)
                change(changed[crate])
                [problem] = unlisted(changed, {**self.SHARED, "jubjub": {"version": "0.10"}})
                self.assertTrue(problem.startswith(f"{crate} uses jubjub: "), problem)


class Workflows(unittest.TestCase):
    def test_every_job_that_publishes_or_can_change_something_is_listed(self):
        """An action runs with the token and the secrets of its job."""
        expected: dict[str, list[str]] = {}
        for path in (p for p in TRACKED if dependabot.WORKFLOW.fullmatch(p)):
            document = workflow(path)
            for name, job in document["jobs"].items():
                permissions = job.get("permissions", document.get("permissions"))
                self.assertIsInstance(permissions, dict, f"{path}#{name}")
                writes = {scope for scope, access in permissions.items() if access == "write"}
                secrets = set(re.findall(r"secrets\.(\w+)", str(job))) - {"GITHUB_TOKEN"}
                if not (path in PUBLISHING or writes & WRITES or secrets
                        or "environment" in job or "secrets" in job):
                    continue
                expected.setdefault(path, []).append(name)
                used = [job.get("uses", ""), *(s.get("uses", "") for s in job.get("steps", []))]
                for called in (u.removeprefix("./") for u in used if u.startswith("./")):
                    if dependabot.WORKFLOW.fullmatch(called):
                        expected[called] = list(workflow(called)["jobs"])
                    else:
                        self.assertIn(called + "/", [entry["path"] for entry in HOLD["paths"]])
        self.assertEqual({path: sorted(jobs) for path, jobs in expected.items()},
                         {path: sorted(jobs) for path, jobs in HOLD["pins"]["jobs"].items()})

    def test_the_actions_of_these_jobs_have_a_group_of_their_own(self):
        """Otherwise one of them would hold every other action of the week."""
        used = {name for path, jobs in HOLD["pins"]["jobs"].items() for name in jobs
                for job in [workflow(path)["jobs"][name]]
                for name in [job.get("uses", ""), *(s.get("uses", "") for s in job.get("steps", []))]}
        actions = {"/".join(name.split("@")[0].split("/")[:2]) + "*" for name in used if "@" in name}
        self.assertEqual(groups("github-actions")[0], ("actions-held", sorted(actions)))

    def test_the_job_of_each_pin_is_read_as_yaml_reads_it(self):
        for path in HOLD["pins"]["jobs"]:
            with self.subTest(path):
                lines = (ROOT / path).read_text(encoding="utf-8").split("\n")
                read = sorted((dependabot.job_of(lines, i), found[2])
                              for i, line in enumerate(lines) if (found := dependabot.USES.fullmatch(line)))
                known = sorted((name, used.split("@")[0]) for name, job in workflow(path)["jobs"].items()
                               for used in [job.get("uses", ""), *(s.get("uses", "")
                                                                   for s in job.get("steps", []))]
                               if "@" in used)
                self.assertTrue(known)
                self.assertEqual(read, known)

    def test_the_gates_are_steps_of_docs_quality_that_fail_it(self):
        steps = workflow(".github/workflows/docs-quality.yml")["jobs"]["quick-gates"]["steps"]
        names_there = [step.get("name", "") for step in steps]
        end = names_there.index("Conventional-commit title (advisory)")
        for gate, action in zip(dependabot.GATES, ("vet", "deny-integrity")):
            [index] = [i for i, name in enumerate(names_there) if name == gate]
            self.assertLess(index, end)
            self.assertNotIn("continue-on-error", steps[index])
            self.assertEqual(steps[index]["run"].replace("\\\n", "").split(), [
                "scripts/ci-new-failure.sh", "bash", "-c", "'python3",
                "scripts/rust-dependency-graphs.py", "fetch", "&&", "python3",
                "scripts/rust-dependency-graphs.py", f"{action}'"])
        self.assertNotRegex("".join(s.get("run", "") for s in steps), r"graphs\.py deny-advisories")

    def test_a_pull_request_and_main_use_the_same_tools(self):
        def install(path: str, job: str) -> tuple[str, set[str]]:
            [step] = [s for s in workflow(path)["jobs"][job]["steps"]
                      if "cargo-vet" in str((s.get("with") or {}).get("tool"))]
            return step["uses"], set(step["with"]["tool"].split(","))

        action, tools = install(".github/workflows/docs-quality.yml", "quick-gates")
        main_action, main_tools = install(".github/workflows/supply-chain.yml", "supply-chain-gates")
        self.assertEqual(action, main_action)
        self.assertEqual(tools, main_tools - {"cargo-cyclonedx"})


class SharedKnowledge(unittest.TestCase):
    """What the queue knows by itself, because a copied queue has no repository around it."""

    def test_the_title_rule_is_that_of_docs_quality(self):
        self.assertEqual(dependabot.TITLE.pattern, side_checks.TITLE.pattern)

    def test_the_python_files_are_those_that_dependabot_updates(self):
        config = workflow(".github/dependabot.yml")
        folders = [entry["directory"].strip("/") for entry in config["updates"]
                   if entry["package-ecosystem"] == "pip"]
        self.assertTrue(folders)
        self.assertEqual(sorted(dependabot.PYTHON), [
            path for path in TRACKED if path.rpartition("/")[0] in folders
            and re.fullmatch(r"(?:.*requirements.*\.(?:txt|in)|pyproject\.toml|setup\.(?:py|cfg)|"
                             r"Pipfile(?:\.lock)?|poetry\.lock)", path.rpartition("/")[2])])


if __name__ == "__main__":
    unittest.main()
