#!/usr/bin/env python3
"""`ci-fast` is ONE job that cannot be skipped, and it may narrow only what it can prove.

`ci_select.py`'s own suite covers the selection math. This one covers
`ci_fast_scope.py` — the Rust / tier decision and the step outputs — and how the two
workflow files wire them:

  * `.github/workflows/ci-fast.yml` — the required check. Pull requests and the merge
    queue, ONE job named `ci-fast`, no `if:`, no `needs:`. A job with no condition can
    be neither skipped (a skipped required check-run reads as SATISFIED to branch
    protection) nor kept alive after its run is superseded.
  * `.github/workflows/ci-main.yml` — the same suite after the merge, as the per-job
    layout, plus what the required set leaves out.

THE DEFECT THESE TESTS ARE SHAPED AROUND: a fallback that returns `tier=full` with an
empty package set would turn every step off and report GREEN WITH NOTHING RUN. Asserting
`tier == "full"` does not catch that, so each fallback here is pushed through the real
step conditions of the real workflow file and the steps that would actually run are
asserted on.

NO CARGO. The required job runs this suite on a tier that promises no toolchain install,
so nothing here may shell out to cargo: the workspace facts are read off the tree.
"""

import contextlib
import io
import json
import os
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest.mock import call, patch

sys.path[:0] = [str(Path(__file__).resolve().parent), str(Path(__file__).resolve().parents[1])]
import ci_fast_scope  # noqa: E402
import ci_select  # noqa: E402
import side_checks  # noqa: E402
from _yaml_seam import yaml_or_local_skip  # noqa: E402
from workspace_members import workspace_members  # noqa: E402

yaml = yaml_or_local_skip()
offline = patch.object(ci_fast_scope, "_read_attempt", side_effect=AssertionError("unexpected gh"))
blocked = offline.start()
unittest.addModuleCleanup(offline.stop)

GATE_FILE = ci_fast_scope.ROOT / ".github/workflows/ci-fast.yml"
MAIN_FILE = ci_fast_scope.ROOT / ".github/workflows/ci-main.yml"
#: The other check of a pull request that tests current main when it is repeated.
SIDE_FILE = ci_fast_scope.ROOT / ".github/workflows/docs-quality.yml"
#: The per-job layout, which now lives in a file of its own.
MAIN_JOBS = ["lint", "test", "test-zkrdf", "test-reason", "conformance",
             "evaluator-docs", "test-backing"]
#: Steps whose absence means the check reported without doing the work it claims.
REAL_WORK = ("clippy (deny warnings, affected and changed crates)", "Tests (nextest)")
PROOF_STEPS = {
    "sparq-zk-exact": ("zk_exact", ["Exact proofs (short suite)"]),
    "sparq-zkrdf": ("zkrdf", [
        "Run the zkRDF unit, integration and documentation tests",
        "Count the instructions of products with private scalars",
        "Exchange zkRDF ASK proofs with the published verifier",
    ]),
}
#: The toy workspace: core <- engine <- server, plus a leaf and a vendored shim.
CRATES = ["core", "engine", "server", "leaf"]


def metadata(root: Path) -> dict:
    """The toy graph includes dependents that have their own workflow steps."""
    deps = {"core": [], "engine": ["core"], "server": ["engine"], "leaf": [], "shim": [],
            "sparq-engine": ["sparq-core"], "sparq-lws-core": ["sparq-engine"],
            "sparq-conformance": ["sparq-engine"], "sparq-merkle-suite": ["sparq-core"],
            "sparq-core": [], "sparq-zk-exact": ["sparq-core"], "sparq-zkrdf": ["sparq-core"]}
    return {
        "workspace_root": str(root),
        "workspace_members": [name for name in deps if name != "shim"],
        "packages": [
            {"id": name, "name": name, "source": None,
             "manifest_path": f"{root}/{'vendor' if name == 'shim' else 'crates'}/{name}/Cargo.toml",
             "dependencies": [{"name": dep} for dep in needs]}
            for name, needs in deps.items()
        ],
    }


class ConditionError(AssertionError):
    """An `if:` this reader does not understand — never silently treated as true."""


def would_run(step: dict, values: dict[str, str]) -> bool:
    """Evaluate a step's `if:` the way the runner would, over the plan's real outputs.

    Anything this cannot resolve RAISES: a reader that quietly answered "true" for an
    expression it did not understand would make every test below vacuous.
    """
    condition = str(step.get("if", "")).strip()
    if not condition:
        return True
    if condition == "github.event_name == 'pull_request' && github.run_attempt > 1":
        return False  # These plan scenarios are first attempts. Rerun tests the other case.
    expr = re.sub(r"!\s*cancelled\(\)", "True", condition)
    expr = re.sub(r"\bcancelled\(\)", "False", expr)
    expr = re.sub(r"\balways\(\)", "True", expr)
    expr = re.sub(r"steps\.plan\.outputs\.(\w+)",
                  lambda m: repr(values[m.group(1)]), expr)
    expr = expr.replace("&&", " and ").replace("||", " or ")
    expr = re.sub(r"!(?!=)", " not ", expr)
    if re.search(r"[A-Za-z_]+\.[A-Za-z_]|[a-z_]+\(\)", expr):
        raise ConditionError(f"unreadable step condition: {condition!r} -> {expr!r}")
    try:
        return bool(eval(expr, {"__builtins__": {}}, {}))  # noqa: S307 - our own workflow
    except Exception as exc:  # pragma: no cover - a malformed condition is a red test
        raise ConditionError(f"could not evaluate {condition!r}: {exc}") from exc


def gate_steps() -> list[dict]:
    return yaml.safe_load(GATE_FILE.read_text())["jobs"]["ci-fast"]["steps"]


def side_steps() -> list[dict]:
    return yaml.safe_load(SIDE_FILE.read_text())["jobs"]["quick-gates"]["steps"]


def shared_test(name: str, *added: str) -> str:
    """A script test with room between its ends, so that changes to both never conflict."""
    return "\n".join([f"NAMES = [{name!r}]", *["#"] * 9, *added])


def steps_that_run(values: dict[str, str]) -> list[str]:
    return [step.get("name") or step.get("uses") for step in gate_steps()
            if would_run(step, values)]


class PlannerCase(unittest.TestCase):
    """The Rust / tier decision, over a real two-parent test merge."""

    def setUp(self):
        self.enterContext(patch.dict(os.environ, GITHUB_RUN_ATTEMPT="1"))
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.git("init", "-q", "-b", "main")
        (self.root / "ci").mkdir()
        (self.root / "ci/path-ownership.toml").write_text(
            '[[map]]\npattern = "notes/**"\nsafe = true\nreason = "prose"\n')
        # A crate is a directory under `crates/` with a manifest, so the toy graph needs
        # manifests — and the constant set needs its own, since a listed crate with no
        # manifest in the tree being planned is dropped.
        for name in [*CRATES, *ci_fast_scope.EVERYTHING]:
            (self.root / "crates" / name).mkdir(parents=True, exist_ok=True)
            (self.root / "crates" / name / "Cargo.toml").write_text(
                f'[package]\nname = "{name}"\n')
        self.commit("base")
        loader = patch.object(ci_select, "load_metadata", lambda *_: metadata(self.root))
        loader.start()
        self.addCleanup(loader.stop)

    def git(self, *args: str) -> str:
        return subprocess.run(
            ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", *args],
            cwd=self.root, check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, name: str) -> None:
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", name)

    def make_merge(self, *paths: str, files: dict[str, str] | None = None,
                   removed: str | None = None) -> None:
        """Check out the merge GitHub tests: main moved on, the branch changed `paths`."""
        self.git("checkout", "-q", "-b", "pr")
        for path, text in [*((p, "change\n") for p in paths), *(files or {}).items()]:
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text(text)
        if removed:
            (self.root / removed).unlink()
        self.commit("change")
        self.git("checkout", "-q", "main")
        (self.root / "crates/core/moved_on_main.rs").write_text("")
        self.commit("main moved")
        self.git("merge", "-q", "--no-ff", "-m", "merge", "pr")

    def plan(self, event: str = "pull_request", sha: str | None = None, base: str = "main"):
        env = {"GITHUB_EVENT_NAME": event, "GITHUB_BASE_REF": base,
               "GITHUB_SHA": sha or self.git("rev-parse", "HEAD")}
        with patch.dict(os.environ, env):
            return ci_fast_scope.plan(self.root)

    def plan_for(self, *paths: str):
        """The plan for a synthetic diff, with no checkout to derive one from."""
        with patch.object(ci_fast_scope, "_diff", lambda *_a, **_k: ("base", list(paths))):
            return self.plan()

    def assert_proofs(self, values, *, tested, linted):
        """Check the actual step conditions and the exact package names passed to clippy."""
        ran = steps_that_run(values)
        self.assertIn(REAL_WORK[0], ran)
        packages = set(re.findall(r"(?:^| )-p (\S+)", values["clippy"]))
        self.assertEqual(packages.intersection(PROOF_STEPS), set(linted))
        for crate, (output, steps) in PROOF_STEPS.items():
            self.assertEqual(values[output], str(crate in tested).lower())
            for step in steps:
                self.assertEqual(step in ran, crate in tested, step)
            for key in ("packages", "filterset", "doc_packages"):
                self.assertNotIn(crate, values[key])
        return ran


class Plan(PlannerCase):
    # -- the event ------------------------------------------------------------
    def test_attempt_reads_are_offline(self):
        self.assertIs(ci_fast_scope._read_attempt, blocked)
        with self.assertRaisesRegex(AssertionError, "unexpected gh"):
            ci_fast_scope._read_attempt("org/repo", 1, 1)

    def test_every_event_but_a_pull_request_into_main_takes_everything(self):
        """The merge queue reaches this file too, and there it must run the whole set:
        the queue's commit is what lands, and nothing after it is required."""
        self.make_merge("crates/engine/src/lib.rs")
        quick = self.plan()
        self.assertEqual((quick.tier, quick.rust, quick.changed, quick.affected, quick.scope),
                         ("quick", True, ["engine"], ["engine", "server"], ["engine"]))
        for event in ("merge_group", "push", "workflow_dispatch", ""):
            with self.subTest(event):
                p = self.plan(event)
                self.assertEqual((p.tier, p.rust), ("full", True))
                self.assertEqual(p.affected, sorted({"engine", *ci_fast_scope.EVERYTHING}))

    # -- tier -----------------------------------------------------------------
    def test_every_audited_full_tier_path_takes_the_full_tier(self):
        """A `_FULL_TIER` entry that matched nothing would silently narrow the check."""
        samples = {
            "crates/sparq-canon/src/lib.rs",
            "crates/sparq-codec/src/lib.rs",
            "crates/sparq-control-name/src/lib.rs",
            "crates/sparq-core/src/store.rs",
            "crates/sparq-crdt/src/lib.rs",
            "crates/sparq-e2ee-ng-broker/src/lib.rs",
            "crates/sparq-e2ee-ng/src/lib.rs",
            "crates/sparq-e2ee-sync/src/lib.rs",
            "crates/sparq-engine-service/src/service.rs",
            "crates/sparq-fedclient/src/lib.rs",
            "crates/sparq-fedclient-wasm/src/lib.rs",
            "crates/sparq-prov-wasm/src/lib.rs",
            "crates/sparq-hdt/src/lib.rs",
            "crates/sparq-http3/src/lib.rs",
            "crates/sparq-jsonld/src/lib.rs",
            "crates/sparq-lws-authn-saml/src/lib.rs",
            "crates/sparq-lws-authn/src/lib.rs",
            "crates/sparq-lws-blob-fs/src/lib.rs",
            "crates/sparq-lws-core/src/auth.rs",
            "crates/sparq-lws-core/src/lws/mod.rs",
            "crates/sparq-lws-core/src/store/blob.rs",
            "crates/sparq-attest/src/nitro.rs",
            "crates/sparq-lws-crypt/src/lib.rs",
            "crates/sparq-mcp/src/lib.rs",
            "crates/sparq-merkle-suite/src/lib.rs",
            "crates/sparq-mpc/src/lib.rs",
            "crates/sparq-mpc-wasm/src/lib.rs",
            "crates/sparq-n3-patch/src/lib.rs",
            "crates/sparq-parse/src/lib.rs",
            "crates/sparq-policy-wasm/src/lib.rs",
            "crates/sparq-policy/src/lib.rs",
            "crates/sparq-query-protocol/src/lib.rs",
            "crates/sparq-secprop-vocab/src/lib.rs",
            "crates/sparq-serve/src/lib.rs",
            "crates/sparq-server/src/http.rs",
            "crates/sparq-shaclc/src/lib.rs",
            "crates/sparq-solid/rules/acp-a.n3",
            "crates/sparq-solid/src/loader.rs",
            "crates/sparq-substrate/src/join.rs",
            "crates/sparq-terse/src/lib.rs",
            "crates/sparq-trust/src/lib.rs",
            "crates/sparq-vc/src/lib.rs",
            "crates/sparq-wac-oracle/src/lib.rs",
            "crates/sparq-whir/src/lib.rs",
            "crates/sparq-zk-compose/src/lib.rs",
            "crates/sparq-zk/src/lib.rs",
            "crates/sparq-zkrdf/src/lib.rs",
        }
        for path in sorted(samples):
            with self.subTest(path):
                self.assertIsNotNone(ci_fast_scope.full_tier_match(path))
        # Every entry of the list must be exercised by one of those samples, so a new
        # surface cannot be added here without a case that proves it matches.
        matched = {ci_fast_scope.full_tier_match(path) for path in samples}
        self.assertEqual({reason for _, reason in ci_fast_scope._FULL_TIER} - matched, set())

    def test_shared_paths_require_an_explicit_proof_choice(self):
        with self.assertRaises(TypeError):
            ci_fast_scope._SharedPath("new-file", "another shared input")

    def test_each_shared_path_selects_the_whole_set_and_its_proof_steps(self):
        """Each entry needs an independent example. Only the proof steps may differ."""
        run = {
            "rust-toolchain", "rust-toolchain.toml", ".cargo/config.toml",
            "vendor/spargebra/src/lib.rs", ".github/workflows/ci-fast.yml",
            "scripts/ci_fast_scope.py", "scripts/check-exact-tests.py",
        }
        defer = {
            "Cargo.toml", "clippy.toml", ".clippy.toml", ".config/nextest.toml",
            ".github/workflows/ci-main.yml", "scripts/ci_select.py", "ci/path-ownership.toml",
            "scripts/ci_audit_inputs.py", "scripts/workspace_members.py",
            "scripts/fetch-conformance.sh", "scripts/lib/fetch-retry.sh", "scripts/ci-free-disk.sh",
        }
        whole = ci_fast_scope.outputs(ci_fast_scope.everything("uncertain", root=self.root))
        matched = []
        for path in sorted(run | defer):
            with self.subTest(path):
                rule = ci_fast_scope.everything_match(path)
                self.assertIsNotNone(rule)
                matched.append(rule)
                plan = self.plan_for(path)
                self.assertEqual(plan.affected, ci_fast_scope.EVERYTHING)
                values = ci_fast_scope.outputs(plan)
                self.assert_proofs(values, tested=PROOF_STEPS if path in run else (),
                                   linted=PROOF_STEPS)
                flag = str(path in run).lower()
                self.assertEqual(values, dict(whole, zk_exact=flag, zkrdf=flag))
                self.assertEqual("left to main" in plan.reason, path in defer)
                self.assertIs(rule.proofs, path in run)
        self.assertCountEqual(matched, ci_fast_scope._EVERYTHING_PATHS)

    def test_any_shared_path_can_require_proofs_in_either_order(self):
        for paths in (("Cargo.toml", "scripts/check-exact-tests.py"),
                      ("scripts/check-exact-tests.py", "Cargo.toml"),
                      ("clippy.toml", "vendor/shim/src/lib.rs", ".config/nextest.toml")):
            with self.subTest(paths):
                plan = self.plan_for(*paths)
                self.assert_proofs(ci_fast_scope.outputs(plan), tested=PROOF_STEPS, linted=PROOF_STEPS)
                self.assertNotIn("left to main", plan.reason)
        plan = self.plan_for("clippy.toml", "Cargo.toml")
        self.assert_proofs(ci_fast_scope.outputs(plan), tested=(), linted=PROOF_STEPS)

    def test_shared_paths_keep_the_suite_of_each_changed_proof_crate(self):
        for changed in (["sparq-zk-exact"], ["sparq-zkrdf"], list(PROOF_STEPS)):
            with self.subTest(changed):
                plan = self.plan_for("Cargo.toml", *(f"crates/{c}/src/lib.rs" for c in changed))
                self.assert_proofs(ci_fast_scope.outputs(plan), tested=changed, linted=PROOF_STEPS)
                for crate in PROOF_STEPS:
                    self.assertEqual(crate in plan.reason, crate not in changed)

    def test_shared_paths_keep_mapped_and_lock_changes(self):
        (self.root / "ci/path-ownership.toml").write_text(
            '[[map]]\npattern = "inputs/**"\nreaders = ["sparq-zkrdf"]\n')
        mapped = self.plan_for("Cargo.toml", "inputs/proof.json")
        self.assert_proofs(ci_fast_scope.outputs(mapped), tested={"sparq-zkrdf"}, linted=PROOF_STEPS)
        with patch.object(ci_fast_scope, "_lock_changes", return_value=({"sparq-zk-exact"}, True)):
            moved = self.plan_for("Cargo.toml", "Cargo.lock")
        self.assert_proofs(ci_fast_scope.outputs(moved), tested={"sparq-zk-exact"}, linted=PROOF_STEPS)

    def test_shared_paths_cannot_hide_uncertainty(self):
        plans = [
            self.plan_for("Cargo.toml", "crates/removed/Cargo.toml"),
            self.plan_for("Cargo.toml", "Cargo.lock"),  # unreadable
        ]
        with patch.object(ci_fast_scope, "_lock_changes", return_value=({"renamed"}, True)):
            plans.append(self.plan_for("Cargo.toml", "Cargo.lock"))
        with patch.object(ci_fast_scope, "_lock_changes", return_value=(set(), False)):
            plans.append(self.plan_for("Cargo.toml", "Cargo.lock"))
        (self.root / "ci/path-ownership.toml").write_text("[[map]\n")
        plans.append(self.plan_for("ci/path-ownership.toml"))
        for plan in plans:
            with self.subTest(plan.reason):
                self.assert_proofs(ci_fast_scope.outputs(plan), tested=PROOF_STEPS, linted=PROOF_STEPS)
                self.assertNotIn("left to main", plan.reason)

    def test_every_path_of_the_diff_is_checked_against_that_table(self):
        """M1: a diff whose FIRST path is an ordinary crate file and whose second is the
        toolchain pin still redefines the build for every crate."""
        p = self.plan_for("crates/leaf/src/lib.rs", "notes/a.md", "rust-toolchain.toml")
        self.assertEqual(p.tier, "full")
        self.assertIn("rust-toolchain.toml", p.reason)
        self.assertLessEqual(set(ci_fast_scope.EVERYTHING), set(p.affected))

    def test_an_ordinary_crate_path_is_not_on_either_table(self):
        """The lists must not be so wide that every diff is a full run."""
        for path in ("crates/sparq-geo/src/lib.rs", "crates/sparq-engine/src/exec.rs",
                     "crates/sparq-bench/src/lib.rs", "crates/sparq-cli/src/main.rs",
                     "crates/sparq-reason/src/lib.rs", "crates/sparq-kb/src/lib.rs",
                     "crates/sparq-geo/Cargo.toml", "Cargo.lock",
                     "docs/x.md", "README.md", "zk/sparql-evaluator/host/src/lib.rs"):
            with self.subTest(path):
                self.assertIsNone(ci_fast_scope.full_tier_match(path))
                self.assertIsNone(ci_fast_scope.everything_match(path))

    def test_a_full_tier_path_forces_the_full_tier_through_the_plan(self):
        """...and a crate's own manifest is a change to that crate, in that crate's tier:
        its features unify over the whole build, which is checked after the merge."""
        self.make_merge("crates/engine/src/lib.rs", "crates/core/src/store.rs")
        listed = patch.object(ci_fast_scope, "_FULL_TIER", [("crates/core/**", "the substrate")])
        with listed, patch.object(ci_fast_scope, "WITNESSES", {"server", "leaf"}):
            p = self.plan()
            scope = p.scope
            manifest = self.plan_for("crates/core/Cargo.toml")
        self.assertEqual(p.tier, "full")
        self.assertIn("the substrate", p.reason)
        # The diff and the witnesses that depend on it: `leaf` doesn't.
        self.assertEqual(scope, ["core", "engine", "server"])
        self.assertEqual((manifest.tier, manifest.changed), ("full", ["core"]))
        self.assertEqual(self.plan_for("crates/leaf/Cargo.toml").changed, ["leaf"])

    def test_a_file_the_map_gives_to_a_listed_crate_takes_that_crates_tier(self):
        """The tier goes by CRATE: the file sits outside the listed directory, and it is
        an input of the listed crate all the same."""
        (self.root / "ci/path-ownership.toml").write_text(
            '[[map]]\npattern = "circuits/**"\ncrates = ["core"]\nreason = "x"\n'
            '[[map]]\npattern = "notes/**"\ncrates = ["leaf"]\nreason = "x"\n')
        with patch.object(ci_fast_scope, "_FULL_TIER", [("crates/core/**", "the substrate")]):
            listed, other = self.plan_for("circuits/a.nr"), self.plan_for("notes/a.md")
        self.assertEqual((listed.tier, listed.scope), ("full", ["core"]))
        self.assertEqual(listed.affected, ["core", "engine", "server"])
        self.assertEqual((other.tier, other.scope), ("quick", ["leaf"]))

    def test_the_whole_set_attributes_a_path_as_a_narrow_plan_does(self):
        """A file the map gives to a crate, next to one that redefines the build: the
        wider answer must still contain the crate the narrow one would have tested."""
        for entry in ('crates = ["leaf"]', 'safe = true\nreaders = ["leaf"]'):
            with self.subTest(entry):
                self.setUp()
                (self.root / "ci/path-ownership.toml").write_text(
                    f'[[map]]\npattern = "circuits/**"\n{entry}\nreason = "x"\n')
                self.commit("map")
                self.make_merge("circuits/a.nr")
                self.assertEqual(self.plan().changed, ["leaf"])
                for label, p in (("stacked", self.plan(base="claude/parent")),
                                 ("whole build", self.plan_for("circuits/a.nr", "Cargo.toml"))):
                    with self.subTest(label):
                        self.assertIn("leaf", p.changed)
                        self.assertIn("leaf", p.affected)

    # -- a path the planner must not lose ---------------------------------------
    def test_a_name_that_is_not_utf_8_is_still_attributed_to_its_crate(self):
        name = os.fsdecode(b"crates/leaf/src/\xff\n.rs")
        try:
            self.make_merge(name)
        except OSError as exc:  # a filesystem that only stores UTF-8 names
            self.skipTest(f"cannot create the file here: {exc}")
        self.assertEqual((self.plan().tier, self.plan().changed), ("quick", ["leaf"]))
        self.assertIn("leaf", self.plan(base="claude/parent").changed)
        # ...and a reason that quotes such a name can be printed and stays on one line.
        out = self.root / "output"
        reason = f"{name}: why"
        with patch.object(ci_fast_scope, "plan", lambda *_: ci_fast_scope.everything(reason)), \
                patch.dict(os.environ, {"GITHUB_OUTPUT": str(out)}), \
                contextlib.redirect_stdout(io.TextIOWrapper(io.BytesIO(), "utf-8")) as shown:
            self.assertEqual(ci_fast_scope.main([]), 0)
            shown.flush()
            printed = shown.buffer.getvalue().decode()
        self.assertIn("why", printed.splitlines()[0])

    def test_a_name_git_would_quote_is_still_attributed_to_its_crate(self):
        """Through the real `git diff`, whose plain output quotes such a name. A quoted
        name is in no crate directory, so it would read as a path nothing depends on."""
        for name in ("é.rs", 'a"b.rs', "a\\b.rs", "a\tb.rs", "a\nb.rs", " a.rs"):
            for path, tier, changed in ((f"crates/leaf/src/{name}", "quick", "leaf"),
                                        (f"vendor/shim/src/{name}", "full", "sparq-core")):
                with self.subTest(path):
                    self.setUp()
                    self.make_merge(path)
                    p = self.plan()
                    self.assertEqual(p.tier, tier)
                    self.assertIn(changed, p.changed)

    def test_a_crate_whose_manifest_cannot_be_read_is_not_a_path_nobody_reads(self):
        """With no readable manifest the directory has no crate, and "no crate reads it"
        would skip every cargo step — the ones that would have reported the manifest."""
        manifest = "crates/leaf/Cargo.toml"
        source = "crates/leaf/src/lib.rs"
        for label, files, removed in (
                ("broken", {manifest: "[package\nname ="}, None),
                ("broken, with a source change", {manifest: "<<<<<<<\n", source: "x"}, None),
                ("no package name", {manifest: "[lib]\n"}, None),
                ("deleted", {}, manifest),
                ("deleted, with a source change", {source: "x"}, manifest),
                ("a directory that never had one", {"crates/new/src/lib.rs": "x"}, None)):
            with self.subTest(label):
                self.setUp()
                self.make_merge(files=files, removed=removed)
                p = self.plan()
                self.assertEqual((p.tier, p.rust), ("full", True))
                self.assertLessEqual(set(ci_fast_scope.EVERYTHING), set(p.affected))
        self.assertEqual(self.plan_for("crates/README.md").tier, "full")

    def test_a_verdict_of_the_map_still_accounts_for_a_path_outside_every_crate(self):
        (self.root / "ci/path-ownership.toml").write_text(
            '[[map]]\npattern = "crates/README.md"\nsafe = true\nreason = "prose"\n')
        self.assertEqual(self.plan_for("crates/README.md").tier, "none")

    # -- Cargo.lock ------------------------------------------------------------
    def _lock(self, *packages: tuple) -> str:
        """`(name, version, source)`, and optionally the dependency entries as written."""
        out = []
        for name, version, source, *needs in packages:
            out.append(f'[[package]]\nname = "{name}"\nversion = "{version}"\n'
                       + (f'source = "{source}"\nchecksum = "ab"\n' if source else "")
                       + (f"dependencies = {json.dumps(needs)}\n" if needs else ""))
        return "\n".join(out)

    REG = "registry+https://github.com/rust-lang/crates.io-index"

    def _lock_merge(self, merged: str, *extra: str) -> ci_fast_scope.Plan:
        """A merge whose branch rewrote Cargo.lock from one external package."""
        (self.root / "Cargo.lock").write_text(self._lock(("leaf", "0.1.0", None),
                                                         ("serde", "1.0.1", self.REG)))
        self.commit("lock")
        self.make_merge(*extra, files={"Cargo.lock": merged})
        return self.plan()

    def test_a_lock_that_only_gains_packages_is_covered_by_the_crates_it_changes(self):
        """Decision: the diff then only ADDS packages or edits first-party records, and
        the crates it changes are what can see the difference."""
        p = self._lock_merge(
            self._lock(("leaf", "0.2.0", None), ("serde", "1.0.1", self.REG),
                       ("new-dep", "0.1.0", self.REG)),
            "crates/leaf/src/lib.rs")
        self.assertEqual((p.tier, p.changed), ("quick", ["leaf"]))

    def test_a_lock_change_no_crate_can_account_for_runs_nothing_by_itself(self):
        """...and with no crate in the diff there is nothing for it to be covered BY.
        What `--locked` would reject is checked after the merge (docs/branch-protection)."""
        p = self._lock_merge(self._lock(("leaf", "0.1.0", None), ("serde", "1.0.1", self.REG),
                                        ("new-dep", "0.1.0", self.REG)))
        self.assertEqual((p.tier, p.rust), ("none", False))

    def test_a_lock_whose_external_packages_moved_takes_the_whole_set(self):
        for label, merged in (
                ("a version bump", self._lock(("serde", "1.0.2", self.REG))),
                ("a package gone", self._lock(("leaf", "0.1.0", None))),
                ("unreadable", "[[package]\nbroken\n")):
            with self.subTest(label):
                self.setUp()
                p = self._lock_merge(merged)
                self.assertEqual(p.tier, "full")
                self.assertLessEqual(set(ci_fast_scope.EVERYTHING), set(p.affected))

    def test_the_whole_set_includes_the_crates_whose_dependencies_moved(self):
        """An upgrade of a dependency no core crate uses: the crates that do use it are
        the ones to test, and the whole set does not contain them by itself."""
        old, new = ("dep", "1.0.0", self.REG), ("dep", "1.0.1", self.REG)
        p = self._lock_plan(
            self._lock(("core", "0.1.0", None), ("leaf", "0.1.0", None, "dep"), old),
            self._lock(("core", "0.2.0", None), ("leaf", "0.1.0", None, "dep"), new))
        self.assertIn("Cargo.lock", p.reason)
        self.assertIn("leaf", p.changed)
        self.assertNotIn("core", p.changed, "a new version number alone moves no dependency")

    def _lock_plan(self, before: str, after: str) -> ci_fast_scope.Plan:
        (self.root / "Cargo.lock").write_text(before)
        self.commit("lock")
        self.make_merge(files={"Cargo.lock": after})
        return self.plan()

    def test_a_dependency_edge_that_moved_is_seen(self):
        """`cargo --locked` accepts an external package pointed at another version already
        in the lock, and every crate above it is then built differently."""
        two = [("dep", "1.0.0", self.REG), ("dep", "2.0.0", self.REG)]
        leaf = ("leaf", "0.1.0", None, "user")
        p = self._lock_plan(
            self._lock(leaf, *two, ("user", "1.0.0", self.REG, "dep 2.0.0")),
            self._lock(leaf, *two, ("user", "1.0.0", self.REG, "dep 1.0.0")))
        self.assertEqual(p.tier, "full")
        self.assertIn("Cargo.lock", p.reason)

    def test_a_crate_whose_own_lock_record_moved_is_a_changed_crate(self):
        one = ("dep", "1.0.0", self.REG)
        p = self._lock_plan(self._lock(("core", "0.1.0", None), ("leaf", "0.1.0", None, "dep"), one),
                            self._lock(("core", "0.1.0", None), ("leaf", "0.1.0", None), one))
        self.assertEqual((p.tier, p.changed), ("quick", ["leaf"]))

    def test_an_edge_that_is_only_written_longer_has_not_moved(self):
        """A second version of `dep` makes cargo spell every edge to the first one out."""
        one, two = ("dep", "1.0.0", self.REG), ("dep", "2.0.0", self.REG)
        core, leaf = ("core", "0.1.0", None, "dep"), ("leaf", "0.1.0", None)
        user = ("user", "1.0.0", self.REG, "dep")
        p = self._lock_plan(
            self._lock(core, leaf, one, user),
            self._lock(("core", "0.1.0", None, "dep 1.0.0"), (*leaf, "dep 2.0.0"), one, two,
                       ("user", "1.0.0", self.REG, f"dep 1.0.0 ({self.REG})")))
        self.assertEqual((p.tier, p.changed), ("quick", ["leaf"]))

    def test_an_edge_to_a_package_that_is_not_there_is_an_uncertainty(self):
        p = self._lock_plan(self._lock(("leaf", "0.1.0", None)),
                            self._lock(("leaf", "0.1.0", None, "ghost")))
        self.assertEqual(p.tier, "full")
        self.assertIn("ghost", p.reason)

    # -- the fallbacks, through the real step conditions -----------------------
    def _fallbacks(self) -> dict[str, ci_fast_scope.Plan]:
        """Every way the planner can decide it cannot trust its own narrowing."""
        out = {}
        self.make_merge("crates/leaf/src/lib.rs")
        out["a stacked pull request"] = self.plan(base="claude/parent")
        out["an unknown checkout"] = self.plan(sha="0" * 40)
        with patch.object(ci_select, "git_changed_paths", side_effect=OSError("unreadable diff")):
            out["an unreadable diff"] = self.plan()
        with patch.object(ci_select, "load_metadata", side_effect=ci_select.SelectorError("x")):
            out["a metadata failure"] = self.plan()
        with patch.object(ci_select, "parse_workspace", side_effect=RuntimeError("boom")):
            out["an unexpected error"] = self.plan()
        out["the merge queue"] = self.plan("merge_group")
        self.setUp()
        self.make_merge()
        out["an empty diff"] = self.plan()
        self.setUp()
        self.make_merge("crates/leaf/src/lib.rs", "vendor/shim/src/lib.rs")
        out["a vendored crate"] = self.plan()
        self.setUp()
        (self.root / "ci/path-ownership.toml").write_text(
            '[[map]]\npattern = "notes/**"\ncrates = ["sparq-renamed"]\nreason = "x"\n')
        out["an attribution that names no member"] = self.plan_for("notes/x.md")
        return out

    def test_every_fallback_takes_the_everything_set(self):
        """It needs no metadata: a fallback is exactly the case where the graph cannot be
        trusted, so narrowing through the graph is what must not happen."""
        for label, p in self._fallbacks().items():
            with self.subTest(label):
                self.assertEqual(p.tier, "full")
                self.assertLessEqual(set(ci_fast_scope.EVERYTHING), set(p.affected))
                self.assertLessEqual(ci_fast_scope.NEXTEST_TODAY, set(p.changed))
                self.assertTrue(p.reason.strip(), "a fallback must say why")

    def test_a_fallback_still_carries_the_crates_the_diff_changed(self):
        """B1. The widest answer may never run LESS than the narrowest: a crate outside
        the constant set is still linted and tested when the diff changed it."""
        self.make_merge("crates/leaf/src/lib.rs")
        with patch.object(ci_select, "load_metadata",
                          side_effect=ci_select.SelectorError("no metadata")):
            p = self.plan()  # the graph failed, but the diff is still known
        self.assertEqual(p.tier, "full")
        self.assertIn("leaf", p.changed)
        self.assertIn("leaf", p.affected)
        values = ci_fast_scope.outputs(p)
        self.assertIn("-p leaf", values["clippy"])
        self.assertIn("-p leaf", values["packages"])

    def test_no_answer_leaves_out_the_crates_the_diff_changed(self):
        """The three that are reached before a diff is asked for: a stacked pull request
        merges after a retarget with the check it already has, the merge queue's commit is
        what lands, and a checkout this does not recognise may be either."""
        self.make_merge("crates/leaf/src/lib.rs")
        self.assertNotIn("leaf", ci_fast_scope.EVERYTHING)
        for label, p in (("stacked", self.plan(base="claude/parent")),
                         ("merge queue", self.plan("merge_group")),
                         ("unknown checkout", self.plan(sha="0" * 40))):
            with self.subTest(label):
                self.assertIn("leaf", p.changed)
                values = ci_fast_scope.outputs(p)
                self.assertIn("-p leaf", values["clippy"])
                self.assertIn("-p leaf", values["packages"])

    def test_a_listed_crate_with_no_manifest_is_dropped_from_the_whole_set(self):
        """m1: `-p <renamed crate>` exits 101 and says nothing about the change, so a
        rename could never merge. The crate tree of the merged commit decides."""
        shutil.rmtree(self.root / "crates/sparq-zkrdf")
        p = ci_fast_scope.everything("why", None, self.root)
        self.assertNotIn("sparq-zkrdf", p.affected)
        self.assertIn("sparq-core", p.affected)
        removed = self.plan_for("Cargo.toml", "crates/sparq-zkrdf/Cargo.toml")
        self.assert_proofs(ci_fast_scope.outputs(removed), tested={"sparq-zk-exact"},
                           linted={"sparq-zk-exact"})

    def test_empty_member_scan_cannot_clear_a_diff_as_having_no_rust_effect(self):
        with patch.object(ci_fast_scope, "_members", return_value={}):
            plan = self.plan_for("README.md")
        self.assertEqual(plan.tier, "full")
        self.assertIn("no readable workspace members", plan.reason)
        self.assertEqual(plan.affected, ci_fast_scope.EVERYTHING)

    def test_no_fallback_can_report_green_with_nothing_run(self):
        """THE BLOCKER THIS FILE EXISTS FOR. `tier == "full"` with an empty package set
        turns every step off, and a job whose steps all skip is GREEN. So each fallback
        is pushed through the real conditions of the real workflow file."""
        for label, p in self._fallbacks().items():
            with self.subTest(label):
                values = ci_fast_scope.outputs(p)
                ran = self.assert_proofs(values, tested=PROOF_STEPS, linted=PROOF_STEPS)
                for step in REAL_WORK:
                    self.assertIn(step, ran, f"{label} would report green without {step}")
                self.assertIn("Run conformance suite", ran)
                self.assertIn("Install cargo-nextest", ran)

    def test_the_full_tier_cannot_be_constructed_with_nothing_to_run(self):
        """Belt to the braces above: the outputs refuse to be written at all."""
        empty = ci_fast_scope.Plan("full", True, "a bug", [], [])
        with self.assertRaises(ci_select.SelectorError):
            ci_fast_scope.outputs(empty)

    def test_a_crate_with_a_leg_of_its_own_is_not_nothing_to_run(self):
        """A dedicated command can be the only test step for a change."""
        legs = {"sparq-zkrdf": "zkrdf", "sparq-merkle-suite": "merkle",
                "sparq-zk-exact": "zk_exact"}
        self.assertEqual(set(legs), ci_fast_scope.DEDICATED)
        for crate, output in sorted(legs.items()):
            with self.subTest(crate):
                values = ci_fast_scope.outputs(
                    ci_fast_scope.Plan("full", True, "", [crate], [crate]))
                self.assertEqual((values["tests_any"], values[output]), ("false", "true"))
                self.assertIn("clippy (deny warnings, affected and changed crates)",
                              steps_that_run(values))

    def test_full_tier_compiles_both_proof_crates_for_a_core_change(self):
        plan = self.plan_for("crates/sparq-core/src/store.rs")
        self.assertEqual((plan.tier, plan.changed), ("full", ["sparq-core"]))
        self.assert_proofs(ci_fast_scope.outputs(plan), tested=(), linted=PROOF_STEPS)

    def test_the_proof_suites_follow_direct_changes_only_in_either_tier(self):
        """A dependency's change reaches both after the merge."""
        for crate in PROOF_STEPS:
            for tier in ("quick", "full"):
                for changed in ([crate], ["sparq-core"], ["sparq-core", crate]):
                    with self.subTest(crate, tier=tier, changed=changed):
                        plan = ci_fast_scope.Plan(tier, True, "", changed, sorted(set(changed) | {crate}))
                        values = ci_fast_scope.outputs(plan)
                        direct = {crate} if crate in changed else set()
                        ran = self.assert_proofs(values, tested=direct,
                                                 linted={crate} if tier == "full" else direct)
                        self.assertEqual("Tests (nextest)" in ran, "sparq-core" in changed)

    # -- no Rust effect --------------------------------------------------------
    #: Outside `crates/` and `vendor/`, a path is inert unless the two tables name it or
    #: the ownership map gives it to a crate. The audit is what makes that sound: it
    #: refuses an undeclared out-of-crate read by any crate.
    INERT = ["README.md", "CHANGELOG.md", "docs/x.md", "bench/plan.md", "js/index.ts",
             "book/src/x.md", "formal/model.tla", "fuzz/fuzz_targets/x.rs", ".trivyignore",
             "zk/sparql-evaluator/host/src/lib.rs", ".github/workflows/pages.yml",
             ".github/dependabot.yml", "scripts/release-notes.py", "deny.toml",
             "supply-chain/audits.toml"]

    def test_a_diff_no_crate_reads_needs_no_cargo_at_all(self):
        """Requirement: no toolchain, no cache restore, no cargo. `cargo metadata` would
        be all three, so the decision must be reached before it is called — and the input
        audit, which shells out to it, must stay off too."""
        with patch.object(ci_select, "load_metadata",
                          side_effect=AssertionError("cargo metadata was called")):
            p = self.plan_for(*self.INERT)
            values = ci_fast_scope.outputs(p)
        self.assertEqual((p.tier, p.rust, values["audit"]), ("none", False, "false"))
        ran = steps_that_run(values)
        self.assertNotIn("Rust (pinned by rust-toolchain.toml)", ran)
        for step in REAL_WORK:
            self.assertNotIn(step, ran)
        self.assertEqual(ci_fast_scope.outputs(ci_fast_scope.everything("why"))["audit"],
                         "true")

    def test_an_inert_path_neither_widens_nor_hides_a_changed_crate(self):
        p = self.plan_for("crates/engine/src/lib.rs", *self.INERT)
        self.assertEqual((p.tier, p.rust, p.changed), ("quick", True, ["engine"]))

    def test_a_path_the_map_gives_to_a_crate_is_that_crates_change(self):
        """m4: the map is read wherever the path sits, so an attribution outside
        `crates/` is not lost to a prefix rule — and `readers` only ever add."""
        (self.root / "ci/path-ownership.toml").write_text(
            '[[map]]\npattern = "research/**"\ncrates = ["leaf"]\nreason = "a design record"\n'
            '[[map]]\npattern = "notes/**"\nsafe = true\nreason = "prose"\n'
            '[[map]]\npattern = "crates/core/src/net.rs"\nreaders = ["leaf"]\nreason = "path dep"\n')
        self.assertEqual(self.plan_for("research/gpu.md").changed, ["leaf"])
        self.assertEqual(self.plan_for("notes/x.md", "research/gpu.md").changed, ["leaf"])
        self.assertEqual(self.plan_for("crates/core/src/net.rs").changed, ["core", "leaf"])

    def test_an_attribution_that_names_no_member_widens_the_check(self):
        (self.root / "ci/path-ownership.toml").write_text(
            '[[map]]\npattern = "research/**"\ncrates = ["sparq-renamed"]\nreason = "x"\n')
        p = self.plan_for("research/gpu.md")
        self.assertEqual(p.tier, "full")
        self.assertIn("sparq-renamed", p.reason)

    # -- outputs ---------------------------------------------------------------
    def test_outputs_are_written_for_every_gated_step(self):
        out = self.root / "output"
        out.write_text("")
        plan = ci_fast_scope.Plan("quick", True, "", ["leaf"], ["leaf"])
        with patch.dict(os.environ, {"GITHUB_OUTPUT": str(out)}), \
                patch.object(ci_fast_scope, "plan", return_value=plan), \
                contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(ci_fast_scope.main([]), 0)
        written = dict(line.split("=", 1) for line in out.read_text().splitlines())
        self.assertEqual(written["tier"], "quick")
        self.assertEqual(written["profile"], "quick")
        self.assertEqual(written["packages"], "-p leaf")
        self.assertEqual(written["filterset"], "package(=leaf)")
        self.assertEqual(written["tests_any"], "true")
        self.assertEqual(written["durable"], "false")
        # Every output the workflow reads must be among them, and nothing may be missing:
        # an unset output is the empty string, which silently turns its step OFF.
        read = set(re.findall(r"steps\.plan\.outputs\.(\w+)", GATE_FILE.read_text()))
        self.assertEqual(sorted(read - set(written)), [])

    def test_each_tier_selects_exactly_what_it_says_it_does(self):
        """No widening: full tests the changed crates and the affected witnesses, and lints
        the affected crates of this check's own set; quick is the changed crates, with
        clippy still covering the closure within that set."""
        full = ci_fast_scope.outputs(ci_fast_scope.Plan(
            "full", True, "", ["sparq-core"],
            ["sparq-core", "sparq-engine", "sparq-geo", "sparq-lws-core", "sparq-solid"]))
        self.assertEqual(full["packages"], "-p sparq-core -p sparq-solid")
        self.assertEqual(full["clippy"], "-p sparq-core -p sparq-engine -p sparq-lws-core -p sparq-solid")
        self.assertEqual(full["durable"], "false")
        self.assertEqual(full["filterset"],
                         "(package(=sparq-core) + package(=sparq-solid)) and "
                         f"not ({ci_fast_scope.slow_filterset()})")
        self.assertEqual(full["profile"], "ci")
        quick = ci_fast_scope.outputs(ci_fast_scope.Plan(
            "quick", True, "", ["sparq-geo"], ["sparq-geo", "sparq-cli"]))
        self.assertEqual((quick["packages"], quick["filterset"], quick["durable"]),
                         ("-p sparq-geo", "package(=sparq-geo)", "false"))
        self.assertEqual(quick["clippy"].split(), ["-p", "sparq-cli", "-p", "sparq-geo"])

    def test_a_shared_input_or_an_uncertainty_still_tests_every_crate_of_the_set(self):
        for plan in (self.plan_for("Cargo.toml"), ci_fast_scope.everything("why")):
            with self.subTest(plan.reason):
                built = set(ci_fast_scope.outputs(plan)["packages"].split()) - {"-p"}
                self.assertLessEqual(ci_fast_scope.NEXTEST_TODAY, built)

    def test_the_filterset_selects_exactly_the_packages_the_command_line_builds(self):
        """MEASURED, nextest 0.9.108: `package(=X)` for a member the `-p` list leaves out
        is accepted (the filterset resolves against the WORKSPACE), but one for a name no
        longer in the workspace fails the run — so the positive half must name what was
        built, and the subtracted slow list is fail-closed on a rename."""
        members = set(ci_fast_scope._members(ci_fast_scope.ROOT).values())
        for tier in ("quick", "full"):
            for plan in (ci_fast_scope.Plan(tier, True, "", ["sparq-geo"], ["sparq-geo", "sparq-cli"]),
                         ci_fast_scope.everything("why")):
                values = ci_fast_scope.outputs(plan)
                with self.subTest(tier=tier, changed=plan.changed):
                    selected, _, subtracted = values["filterset"].partition(" and not ")
                    named = set(re.findall(r"package\(=([\w-]+)\)", selected))
                    built = set(values["packages"].split()) - {"-p"}
                    self.assertTrue(named)
                    self.assertEqual(named, built)
                    self.assertEqual(
                        set(re.findall(r"package\(=([\w-]+)\)", subtracted)) - members, set())

    def test_a_package_with_no_library_is_left_out_of_the_doctest_step(self):
        """`cargo test -p <bin-only crate> --doc` exits 101 "no library targets found".
        It is survivable on main only because the command names other packages too."""
        values = ci_fast_scope.outputs(
            ci_fast_scope.Plan("quick", True, "", ["sparq-cli"], ["sparq-cli"]))
        self.assertEqual(values["doc_packages"], "")
        self.assertNotIn("Doctests (nextest does not run these)", steps_that_run(values))
        mixed = ci_fast_scope.outputs(ci_fast_scope.Plan(
            "quick", True, "", ["sparq-cli", "sparq-geo"], ["sparq-cli", "sparq-geo"]))
        self.assertEqual(mixed["doc_packages"], "-p sparq-geo")

    def test_the_everything_set_is_every_crate_this_job_can_test(self):
        self.assertEqual(ci_fast_scope.EVERYTHING,
                         sorted({*ci_fast_scope.NEXTEST_TODAY, *ci_fast_scope.DEDICATED,
                                 "sparq-conformance"}))
        values = ci_fast_scope.outputs(ci_fast_scope.everything("why"))
        for key in ("clippy_any", "tests_any", "durable", "merkle", "zkrdf", "zk_exact", "conformance",
                    "lws_default", "guards", "audit", "unsafe_register"):
            with self.subTest(key):
                self.assertEqual(values[key], "true")

    def test_unsafe_check_covers_the_register_and_its_parser(self):
        for path in ("crates/sparq-example/tests/demo.rs", "compliance/memsafety/unsafe-register.md",
                     "scripts/unsafe-gate.py", "scripts/lib/unsafe_register.py", "scripts/lib/ratchet.py"):
            with self.subTest(path=path):
                plan = ci_fast_scope.Plan("none", False, "", paths=[path])
                self.assertEqual(ci_fast_scope.outputs(plan)["unsafe_register"], "true")

    def test_the_ratchet_keys_on_the_closure_in_both_tiers(self):
        """An engine change is a quick tier but must still run the W3C ratchet."""
        for tier in ("quick", "full"):
            plan = ci_fast_scope.Plan(tier, True, "", ["sparq-engine"],
                                      ["sparq-engine", "sparq-conformance"])
            self.assertEqual(ci_fast_scope.outputs(plan)["conformance"], "true", tier)

    def test_the_guards_run_on_their_own_inputs_and_on_every_full_tier(self):
        """They are Python and no cargo, so they run on a tier that installs no toolchain
        — which is why nothing in this file may shell out to cargo — and they cost a
        prose-only diff nothing, which is why they key on their inputs, not on the tier."""
        docs = ci_fast_scope.Plan("none", False, "prose", paths=["docs/x.md"])
        self.assertEqual(ci_fast_scope.outputs(docs)["guards"], "false")
        for path in ("scripts/check-nextest-slow-list.py",
                     ".github/workflows/nightly-alerts.yml",
                     ".github/actions/zk-exact-setup/action.yml",
                     "crates/sparq-policy-new/Cargo.toml"):
            with self.subTest(path):
                touched = ci_fast_scope.Plan("none", False, "", paths=[path])
                self.assertEqual(ci_fast_scope.outputs(touched)["guards"], "true")
        leaf = ci_fast_scope.Plan("quick", True, "", ["sparq-geo"], ["sparq-geo"],
                                  paths=["crates/sparq-geo/src/lib.rs"])
        self.assertEqual(ci_fast_scope.outputs(leaf)["guards"], "false")
        full = ci_fast_scope.Plan("full", True, "", ["sparq-core"], ["sparq-core"],
                                  paths=["crates/sparq-core/src/lib.rs"])
        self.assertEqual(ci_fast_scope.outputs(full)["guards"], "true")
        p = self.plan_for("scripts/tests/test_ci_fast_scope.py")
        self.assertEqual((p.tier, p.rust), ("none", False))
        ran = steps_that_run(ci_fast_scope.outputs(p))
        self.assertIn("The selection's own guards", ran)
        self.assertNotIn("Rust (pinned by rust-toolchain.toml)", ran)

    def test_the_slow_list_is_read_from_the_nextest_config(self):
        entries = ci_fast_scope.slow_tests()
        self.assertTrue(entries)
        for entry in entries:
            with self.subTest(entry["filter"]):
                self.assertTrue(entry["reason"].strip() and entry["main_step"].strip())
                self.assertRegex(entry["filter"], r"^package\(=[\w-]+\) & binary\(=[\w-]+\)$")
        self.assertEqual(ci_fast_scope.slow_filterset(),
                         " + ".join(e["filter"] for e in entries))

    # -- the local entry point -------------------------------------------------
    def test_forced_retry_keeps_proofs_even_for_a_manifest_only_diff(self):
        self.make_merge("Cargo.toml")
        out = self.root / "output"
        env = {"GITHUB_OUTPUT": str(out), "GITHUB_EVENT_NAME": "pull_request",
               "GITHUB_BASE_REF": "main", "GITHUB_SHA": self.git("rev-parse", "HEAD")}
        with patch.dict(os.environ, env), contextlib.redirect_stdout(io.StringIO()) as buf, \
                patch.object(ci_fast_scope, "_first_success", return_value=1) as history:
            self.assertEqual(ci_fast_scope.main(["--everything", "planning failed",
                                                 "--repo-root", str(self.root),
                                                 "--tables-root", str(ci_fast_scope.ROOT)]), 0)
        history.assert_not_called()
        values = dict(line.split("=", 1) for line in out.read_text().splitlines())
        self.assert_proofs(values, tested=PROOF_STEPS, linted=PROOF_STEPS)
        self.assertEqual(buf.getvalue().splitlines()[0], "planning failed")

    def test_planner_prints_which_proof_suites_wait_for_main(self):
        self.make_merge("Cargo.toml")
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            self.assertEqual(ci_fast_scope.main(["--base", "HEAD^1", "--repo-root", str(self.root),
                                                 "--tables-root", str(ci_fast_scope.ROOT)]), 0)
        reason = buf.getvalue().splitlines()[0]
        self.assertIn("Cargo.toml", reason)
        self.assertIn("proof suites left to main", reason)
        for crate in PROOF_STEPS:
            self.assertIn(crate, reason)

    def test_the_planner_prints_what_to_run_locally(self):
        """`--base origin/main` is how an author gets the same answer the gate gets, from
        where they actually stand: on their branch, before any merge."""
        self.git("checkout", "-q", "-b", "local")
        (self.root / "crates/engine/src").mkdir(parents=True, exist_ok=True)
        (self.root / "crates/engine/src/lib.rs").write_text("change\n")
        self.commit("change")
        (self.root / ".config").mkdir(exist_ok=True)
        (self.root / ".config/nextest.toml").write_text(
            (ci_fast_scope.ROOT / ".config/nextest.toml").read_text())
        buf = io.StringIO()
        with patch.dict(os.environ, {"GITHUB_EVENT_NAME": "pull_request",
                                     "GITHUB_BASE_REF": "main"}, clear=False), \
                contextlib.redirect_stdout(buf):
            self.assertEqual(
                ci_fast_scope.main(["--base", "main", "--repo-root", str(self.root)]), 0)
        self.assertIn("tier=quick", buf.getvalue())
        self.assertIn("cargo clippy", buf.getvalue())


class Repeat(PlannerCase):
    """A real test merge with a full plan and a read-only attempt history."""

    def setUp(self):
        super().setUp()
        self.make_merge("crates/sparq-core/src/store.rs")
        self.first = self.plan()
        self.assertEqual(self.first.tier, "full")
        self.row = {"repository": {"full_name": "org/repo"}, "id": 81, "run_attempt": 1,
                    "event": "pull_request", "head_sha": self.git("rev-parse", "HEAD^2"),
                    "path": ".github/workflows/ci-fast.yml", "status": "completed",
                    "conclusion": "success"}
        self.enterContext(patch.dict(os.environ, GITHUB_RUN_ATTEMPT="2", GITHUB_RUN_ID="81",
                                     GITHUB_REPOSITORY="org/repo", GH_TOKEN="fixture"))
        self.api = self.enterContext(patch.object(ci_fast_scope, "_read_attempt",
                                                  return_value=json.dumps(self.row)))

    def test_first_attempt_and_missing_context_do_not_read_history(self):
        git = self.enterContext(patch.object(ci_fast_scope, "_git", wraps=ci_fast_scope._git))
        for key, values in (("GITHUB_RUN_ATTEMPT", ("1", "0", "-1", "", "bad", "+2")),
                            ("GITHUB_RUN_ID", ("0", "-1", "", "bad", "8_1")),
                            ("GITHUB_REPOSITORY", ("",)), ("GH_TOKEN", ("",))):
            for value in values:
                with self.subTest(key=key, value=value), patch.dict(os.environ, {key: value}):
                    self.assertEqual(self.plan_for("crates/sparq-core/src/store.rs"), self.first)
        git.assert_not_called()
        self.api.assert_not_called()

    def test_only_a_pull_request_into_main_can_repeat(self):
        for event, base in (("merge_group", "main"), ("push", "main"), ("", "main"),
                            ("pull_request", "other")):
            with self.subTest(event=event, base=base):
                p = self.plan(event, base=base)
                self.assertEqual((p.tier, p.affected), ("full", ci_fast_scope.EVERYTHING))
        self.assertEqual(ci_fast_scope.plan(self.root, "HEAD^1"), self.first)
        self.api.assert_not_called()

    def test_a_batch_of_the_merge_queue_gets_the_plan_of_a_repeat(self):
        for path, linted in (("crates/sparq-core/src/store.rs", "-p sparq-core -p sparq-engine "
                              "-p sparq-lws-core -p sparq-zk-exact -p sparq-zkrdf"),
                             ("crates/leaf/src/lib.rs", "-p leaf")):
            repeat = self.plan_for(path)
            again = ci_fast_scope.outputs(repeat)
            for ref, short in (("refs/heads/claude/merge-batch-3", True), ("refs/heads/main", False),
                               ("refs/tags/claude/merge-batch-3", False), ("", False)):
                with (self.subTest(path=path, ref=ref),
                      patch.dict(os.environ, GITHUB_EVENT_NAME="push", GITHUB_REF=ref,
                                 GITHUB_RUN_ATTEMPT="1"),
                      patch.object(ci_fast_scope, "_diff", lambda *_a, **_k: ("base", [path]))):
                    p = self.plan("push", base="")
                    if not short:
                        self.assertEqual((p.tier, p.affected), ("full", ci_fast_scope.EVERYTHING))
                        continue
                    self.assertEqual((p.tier, p.changed, p.affected, p.paths),
                                     (repeat.tier, repeat.changed, repeat.affected, repeat.paths))
                    values = ci_fast_scope.outputs(p)
                    self.assertEqual(values["clippy"], linted)
                    self.assertEqual(values, {**again, "batch": "true"})
                    # A batch can change many crates, so it frees disk space first.
                    disk = next(s for s in gate_steps() if s.get("name") == "Free runner disk")
                    self.assertEqual([would_run(disk, v) for v in (values, again)],
                                     [True, again["tier"] == "full"])

    def test_only_a_completed_success_for_the_requested_attempt_matches(self):
        wrong = {"id": [82, "81", 81.0], "run_attempt": [2, 0, True, "1"],
                 "repository": [{"full_name": "org/other"}],
                 "head_sha": [self.git("rev-parse", "HEAD"), "a" * 40],
                 "event": ["push", "merge_group"], "status": ["in_progress"],
                 "path": [".github/workflows/ci-fast.yml.bak", "ci-fast.yml",
                          ".github/workflows/other.yml@main", None],
                 "conclusion": ["failure", "cancelled", "skipped", "neutral", None, True]}
        for key, values in wrong.items():
            for value in [*values, "missing"]:
                with self.subTest(key=key, value=value):
                    row = {**self.row, key: value}
                    if value == "missing":
                        del row[key]
                    self.api.return_value = json.dumps(row)
                    self.assertIsNone(ci_fast_scope._first_success(self.root))

    def test_unreadable_history_keeps_the_original_plan(self):
        for error in (OSError("no gh"), subprocess.CalledProcessError(1, "gh"),
                      b"\xff", "{", "null", "[]", "{}"):
            with self.subTest(error=error):
                self.api.side_effect = [error]
                self.assertEqual(self.plan(), self.first)

    def test_an_unverified_attempt_cannot_be_skipped_to_find_a_later_success(self):
        with patch.dict(os.environ, GITHUB_RUN_ATTEMPT="3"):
            for invalid in ({"id": 99}, {"conclusion": True}, {"conclusion": ""}):
                with self.subTest(invalid=invalid):
                    self.api.side_effect = [json.dumps({**self.row, **invalid}),
                                            json.dumps(dict(self.row, run_attempt=2))]
                    self.assertEqual(self.plan(), self.first)

    def test_a_label_or_queue_entry_cannot_shorten_a_retry_after_failure(self):
        event = self.root / "event.json"
        event.write_text('{"pull_request":{"labels":[{"name":"quick"}]}}')
        self.api.return_value = json.dumps(dict(self.row, conclusion="failure"))
        with patch.dict(os.environ, GITHUB_EVENT_PATH=str(event), QUEUE_MAIN="b" * 40,
                        BUILT_WITH="b" * 40):
            self.assertEqual(self.plan(), self.first)
        self.api.assert_called_once_with("org/repo", 81, 1)

    def test_first_success_survives_later_repeats_including_failure_and_cancellation(self):
        for history, first in [(("failure", "cancelled"), None),
                               (("failure", "success"), 2),
                               (("success", "success"), 1),
                               (("success", "failure"), 1),
                               (("failure", "success", "cancelled"), 2)]:
            with self.subTest(history=history), patch.dict(
                    os.environ, GITHUB_RUN_ATTEMPT=str(len(history) + 1)):
                self.api.reset_mock()
                self.api.side_effect = [json.dumps(dict(self.row, run_attempt=n, conclusion=result))
                                        for n, result in enumerate(history, 1)]
                p = self.plan()
                expected = [call("org/repo", 81, n) for n in range(1, (first or len(history)) + 1)]
                self.assertEqual(self.api.call_args_list, expected)
                if first is None:
                    self.assertEqual(p, self.first)
                else:
                    self.assertEqual((p.tier, p.repeat_of), ("quick", first))
                    self.assertIn(f"repeat after attempt {first} passed", p.reason)

    def test_quick_and_none_are_unchanged(self):
        for path, tier in (("crates/leaf/src/lib.rs", "quick"), ("notes/a.md", "none")):
            with self.subTest(path=path):
                with patch.dict(os.environ, GITHUB_RUN_ATTEMPT="1"):
                    ordinary = self.plan_for(path)
                self.assertEqual(ordinary.tier, tier)
                self.assertEqual(self.plan_for(path), ordinary)
        self.api.assert_not_called()

    def test_repeat_keeps_full_clippy_and_static_checks_but_tests_only_the_change(self):
        values = ci_fast_scope.outputs(self.plan())
        self.assertEqual((values["tier"], values["profile"]), ("quick", "quick"))
        self.assertEqual(values["clippy"], "-p sparq-core -p sparq-engine -p sparq-lws-core "
                         "-p sparq-zk-exact -p sparq-zkrdf")
        self.assertEqual(values["clippy_features"], "--features sparq-lws-core/authn-saml")
        self.assertEqual(values["packages"], "-p sparq-core")
        self.assertEqual(values["doc_packages"], "-p sparq-core")
        self.assertEqual(values["filterset"], "package(=sparq-core)")
        self.assertEqual(values["features"], "")
        ran = self.assert_proofs(values, tested=(), linted=PROOF_STEPS)
        for step in ("Tests (nextest)", "Doctests (nextest does not run these)",
                     "Match unsafe sites to register rows and report counts", "The selection's own guards",
                     "Every out-of-crate test input is declared", "Run conformance suite",
                     "Enforce ratchet (pass+divergence count must not regress)",
                     "clippy (deny warnings, LWS server without the SAML suite)"):
            self.assertIn(step, ran)
        self.assertNotIn("Frozen SHA Merkle suite compatibility", ran)
        self.assertFalse(any(step.startswith("Durable restart") for step in ran))
        lws = ci_fast_scope.outputs(self.plan_for("crates/sparq-lws-core/src/lib.rs"))
        self.assertEqual((lws["profile"], lws["durable"], lws["features"]),
                         ("quick", "false", "--features sparq-lws-core/authn-saml"))

    def test_even_direct_proof_changes_are_only_compiled_on_a_repeat(self):
        for crate in PROOF_STEPS:
            with self.subTest(crate=crate):
                values = ci_fast_scope.outputs(self.plan_for(f"crates/{crate}/src/lib.rs"))
                ran = self.assert_proofs(values, tested=(), linted={crate})
                self.assertEqual(values["tier"], "quick")
                self.assertNotIn("Install cargo-nextest", ran)
                self.assertNotIn("Run conformance suite", ran)
        merkle = ci_fast_scope.outputs(self.plan_for("crates/sparq-merkle-suite/src/lib.rs"))
        self.assertIn("Frozen SHA Merkle suite compatibility", steps_that_run(merkle))

    def test_shared_inputs_keep_the_build_but_only_test_actual_changes(self):
        for paths, packages in [(("Cargo.toml",), ""),
                                (("rust-toolchain.toml", "crates/leaf/src/lib.rs",
                                  "crates/sparq-zkrdf/src/lib.rs"), "-p leaf")]:
            with self.subTest(paths=paths):
                with patch.dict(os.environ, GITHUB_RUN_ATTEMPT="1"):
                    full = ci_fast_scope.outputs(self.plan_for(*paths))
                values = ci_fast_scope.outputs(self.plan_for(*paths))
                self.assertEqual((values["tier"], values["profile"]), ("quick", "quick"))
                for key in ("clippy", "clippy_features", "lws_default", "unsafe_register", "guards"):
                    self.assertEqual(values[key], full[key], key)
                self.assertEqual((values["packages"], values["doc_packages"]), (packages, packages))
                ran = self.assert_proofs(values, tested=(), linted=PROOF_STEPS)
                self.assertEqual("Tests (nextest)" in ran, bool(packages))
                self.assertIn("Run conformance suite", ran)
                self.assertNotIn("Frozen SHA Merkle suite compatibility", ran)

    def test_uncertainty_still_runs_everything_even_with_a_shared_input(self):
        plans = [self.plan_for(), self.plan(sha="0" * 40),
                 self.plan_for("crates/removed/Cargo.toml"),
                 self.plan_for("Cargo.toml", "crates/removed/Cargo.toml"),
                 self.plan_for("Cargo.toml", "Cargo.lock")]
        with patch.object(ci_select, "git_changed_paths", side_effect=OSError("diff")):
            plans.append(self.plan())
        with patch.object(ci_select, "load_metadata", side_effect=RuntimeError("planner")):
            plans.append(self.plan())
        for moved in (({"renamed"}, True), (set(), False)):
            with patch.object(ci_fast_scope, "_lock_changes", return_value=moved):
                plans.append(self.plan_for("Cargo.toml", "Cargo.lock"))
                plans.append(self.plan_for("Cargo.lock"))
        for p in plans:
            with self.subTest(reason=p.reason):
                self.assertEqual((p.tier, p.affected), ("full", ci_fast_scope.EVERYTHING))
                values = ci_fast_scope.outputs(p)
                self.assert_proofs(values, tested=PROOF_STEPS, linted=PROOF_STEPS)
                self.assertEqual((values["profile"], values["durable"]), ("ci", "true"))
        self.api.assert_not_called()


class WorkspaceMembers(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for name in ("b", "a"):
            path = self.root / "crates" / name
            path.mkdir(parents=True)
            (path / "Cargo.toml").touch()

    def test_glob_is_sorted_and_ignores_files_and_duplicate_paths(self):
        (self.root / "crates/README.md").touch()
        self.assertEqual(workspace_members(self.root, {"members": ["crates/*", "crates/a"]}),
                         ["crates/a", "crates/b"])

    def test_exclude_applies_to_globs_but_explicit_members_win(self):
        ws = {"members": ["crates/*"], "exclude": ["crates/a"]}
        self.assertEqual(workspace_members(self.root, ws), ["crates/b"])
        ws["members"].append("crates/a")
        self.assertEqual(workspace_members(self.root, ws), ["crates/a", "crates/b"])

    def test_directory_without_manifest_fails_unless_excluded(self):
        (self.root / "crates/empty").mkdir()
        ws = {"members": ["crates/*"]}
        with self.assertRaisesRegex(ValueError, "empty.*Cargo.toml"):
            workspace_members(self.root, ws)
        ws["exclude"] = ["crates/empty"]
        self.assertEqual(workspace_members(self.root, ws), ["crates/a", "crates/b"])

    def test_a_missing_match_fails_even_when_another_pattern_resolves(self):
        with self.assertRaisesRegex(ValueError, "missing"):
            workspace_members(self.root, {"members": ["crates/*", "missing/*"]})

    def test_empty_workspace_is_an_error(self):
        for ws in ({}, {"members": []}, {"members": ["crates/*"], "exclude": ["crates"]}):
            with self.subTest(ws=ws), self.assertRaises(ValueError):
                workspace_members(self.root, ws)


class WorkspaceFacts(unittest.TestCase):
    """Pinned against the real workspace, read off the TREE and never from cargo: the
    guards that run this file can fire on a tier that promises no toolchain at all."""

    @classmethod
    def setUpClass(cls):
        cls.members = ci_fast_scope._members(ci_fast_scope.ROOT)
        cls.ownership = ci_select.load_ownership_map(
            str(ci_fast_scope.ROOT / "ci/path-ownership.toml"))

    def test_the_crate_directories_are_the_workspace_members(self):
        """The attribution rule is `crates/<dir>` -> the manifest's package name, so a
        member living anywhere else would be invisible to it."""
        root = ci_fast_scope.ROOT
        listed = workspace_members(root, tomllib.loads((root / "Cargo.toml").read_text())["workspace"])
        self.assertGreater(len(listed), 50, "the workspace manifest was not found")
        self.assertEqual(sorted(self.members), sorted(listed))
        self.assertEqual([d for d, name in self.members.items() if d != f"crates/{name}"], [])

    def test_every_dependent_a_full_run_only_lints_is_tested_on_main(self):
        """The full tier leaves these to ci-main.yml, so that file must name them all."""
        workspace = ci_select.parse_workspace(ci_select.load_metadata(None, str(ci_fast_scope.ROOT)))
        self.assertLessEqual(ci_fast_scope.WITNESSES, ci_fast_scope.NEXTEST_TODAY)
        for witness in ci_fast_scope.WITNESSES:
            self.assertIn(witness, ci_select.reverse_closure("sparq-core", workspace.reverse_adj))
        main = (ci_fast_scope.ROOT / ".github/workflows/ci-main.yml").read_text()
        for crate in sorted(ci_fast_scope.NEXTEST_TODAY | ci_fast_scope.DEDICATED - {"sparq-zk-exact"}):
            with self.subTest(crate):
                self.assertRegex(main, rf"-p {crate}(?![\w-])")

    def test_no_change_to_a_member_can_shrink_what_runs_for_it(self):
        """B1, over every member: a README, a manifest or the lock beside a source change
        never takes that crate out of clippy or out of the tests."""
        # `everything` reads the members again on each call; nothing changes them here.
        members = patch.object(ci_fast_scope, "_members", lambda *_: self.members)
        members.start()
        self.addCleanup(members.stop)
        for directory, crate in sorted(self.members.items()):
            with self.subTest(crate):
                for extra in (f"{directory}/README.md", f"{directory}/Cargo.toml"):
                    # A declared `readers` entry may add more crates; none may be lost.
                    self.assertIn(
                        crate,
                        ci_fast_scope._changed_crates([extra], self.members, self.ownership),
                        f"{extra} is not attributed to {crate}")
                values = ci_fast_scope.outputs(
                    ci_fast_scope.Plan("quick", True, "", [crate], [crate]))
                self.assertIn(f"-p {crate}", values["clippy"])
                if crate not in ci_fast_scope.DEDICATED:
                    self.assertIn(f"-p {crate}", values["packages"])
                whole = ci_fast_scope.everything("why", [f"{directory}/src/lib.rs"])
                self.assertIn(crate, whole.changed)
                self.assertIn(crate, whole.affected)

    def test_the_packages_with_no_library_are_the_real_ones(self):
        """`cargo test -p <crate> --doc` exits 101 for a package with no library target."""
        without_lib, with_lib = set(), set()
        for manifest in sorted((ci_fast_scope.ROOT / "crates").glob("*/Cargo.toml")):
            text = manifest.read_text()
            name = re.search(r'(?m)^\s*name\s*=\s*"([^"]+)"', text)
            if not name:
                continue
            # A cdylib-only library has no doctests either: rustdoc does not run them
            # for that crate type, and `cargo test --doc` on it alone still exits 101.
            kinds = re.search(r'(?m)^\s*crate-type\s*=\s*\[([^\]]*)\]', text)
            doctestable_kind = kinds is None or bool(
                {"lib", "rlib", "proc-macro"} & set(re.findall(r'"([^"]+)"', kinds.group(1))))
            has_lib = ((manifest.parent / "src/lib.rs").is_file()
                       or re.search(r"(?m)^\[lib\]", text) is not None) and doctestable_kind
            (with_lib if has_lib else without_lib).add(name.group(1))
        self.assertGreater(len(with_lib), 20, "the crate tree was not found")
        self.assertEqual(ci_fast_scope.NO_DOCTESTS & with_lib, set(),
                         "a crate on the no-doctest list does have a library target")
        self.assertEqual(without_lib - ci_fast_scope.NO_DOCTESTS, set(),
                         "a crate with no library target is missing from NO_DOCTESTS, so "
                         "the doctest step would exit 101 when only that crate changed")

    def test_every_crate_of_the_sensitive_families_is_on_the_full_tier_list(self):
        families = re.compile(r"^sparq-(lws|zk|policy|trust|wac|secprop|e2ee|vc|canon|mpc)")
        covered = [c for c in self.members.values() if families.match(c)]
        self.assertGreater(len(covered), 10)
        for crate in sorted(covered):
            with self.subTest(crate):
                self.assertIsNotNone(ci_fast_scope.full_tier_match(f"crates/{crate}/src/lib.rs"))

    def test_no_module_of_the_fail_closed_crates_is_exempt(self):
        """The three crates listed WHOLE stay whole. An exemption would need a module
        SHOWN to have no access-control, crypto, session, storage or network role, and the
        scan below finds none such — so if one is ever added while this still finds nothing
        clean, that is an exemption with no proof behind it, and this says so."""
        risky = re.compile(
            r"auth|acl|wac|token|credential|secret|\bkey\b|crypt|cipher|sign|session|cookie"
            r"|tls|cert|listen|socket|tcp|http|request|header|fs::|File::|read_to_string"
            r"|std::env|Command|store|blob|snapshot|backup|perm|open\(|write\(|Path", re.I)
        scanned, clean = [], []
        for crate in ("sparq-solid", "sparq-lws-core", "sparq-server"):
            for path in sorted((ci_fast_scope.ROOT / "crates" / crate / "src").rglob("*.rs")):
                rel = str(path.relative_to(ci_fast_scope.ROOT))
                scanned.append(rel)
                self.assertIsNotNone(ci_fast_scope.full_tier_match(rel), f"{rel} is exempt")
                if not risky.search(path.read_text(errors="replace")):
                    clean.append(rel)
        self.assertGreater(len(scanned), 100, "almost no files — is the tree there?")
        self.assertEqual(clean, [], "these name none of those surfaces, so they could be "
                                    "candidates for an exemption with that scan as its proof")



class ConditionReader(unittest.TestCase):
    """The reader the tests above lean on must not pass what it cannot read."""

    VALUES = {"tier": "full", "rust": "true", "doc_packages": "-p x"}

    def test_it_reads_the_forms_the_workflow_uses(self):
        self.assertTrue(would_run({"if": "steps.plan.outputs.rust == 'true'"}, self.VALUES))
        self.assertFalse(would_run({"if": "steps.plan.outputs.rust == 'false'"}, self.VALUES))
        self.assertTrue(would_run({"if": "steps.plan.outputs.doc_packages != ''"}, self.VALUES))
        self.assertTrue(would_run(
            {"if": "steps.plan.outputs.rust == 'true' && !cancelled()"}, self.VALUES))
        self.assertTrue(would_run({}, self.VALUES))

    def test_it_raises_on_anything_else(self):
        for condition in ("github.event_name == 'push'", "success()",
                          "steps.other.outputs.x == 'true'"):
            with self.subTest(condition), self.assertRaises(ConditionError):
                would_run({"if": condition}, self.VALUES)

    def test_an_unset_output_is_a_missing_key_not_a_silent_false(self):
        with self.assertRaises(KeyError):
            would_run({"if": "steps.plan.outputs.absent == 'true'"}, self.VALUES)


class Rerun(unittest.TestCase):
    """Run the actual steps from a depth-two checkout of the old merge."""

    steps = staticmethod(gate_steps)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.origin, self.repo = self.tmp / "origin", self.tmp / "checkout"
        self.origin.mkdir()
        self.out = self.tmp / "output"
        _, self.refresh, self.plan = self.steps()[:3]
        self.git("init", "-qb", "main")
        for rel in ("scripts/ci_fast_scope.py", "scripts/ci_select.py", ".config/nextest.toml",
                    "ci/path-ownership.toml", ".github/workflows/ci-fast.yml",
                    "scripts/ci-refresh-merge.sh", "scripts/side_checks.py",
                    "scripts/lib/__init__.py", "scripts/lib/post_merge.py",
                    "crates/sparq-core/Cargo.toml"):  # the planner needs one member
            target = self.origin / rel
            target.parent.mkdir(exist_ok=True, parents=True)
            shutil.copy(ci_fast_scope.ROOT / rel, target)
        # The planner refuses a tree without a crate.
        crate = self.origin / "crates/one/Cargo.toml"
        crate.parent.mkdir(parents=True)
        crate.write_text('[package]\nname = "one"\n')
        (self.origin / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/*"]\n')
        self.commit("old", "old main")
        # The isolated planner must never find a real gh or cargo.
        for tool in ("bash", "cat", "git", "grep", "mktemp", "python3", "sed", "sort", "tar"):
            (self.tmp / tool).symlink_to(shutil.which(tool))
        (self.tmp / "gh").write_text("""#!/bin/sh
printf '%s\\n' "$@" >> "$RUNNER_TEMP/requests"
test "$GH_TOKEN" = fixture || exit 1
cat "$RUNNER_TEMP/attempt-${4##*/}"
exit "$API_STATUS"
""")
        (self.tmp / "gh").chmod(0o755)

    def checkout(self, path="note.md", text="reviewed"):
        self.git("checkout", "-qb", "topic")
        self.head = self.commit(path, text)
        self.git("checkout", "-qb", "preview", "main")
        self.git("merge", "--no-ff", "-qm", "first run", "topic")
        self.original = self.git("rev-parse", "HEAD")
        self.git("update-ref", "refs/pull/7/merge", self.original)
        self.git("checkout", "-q", "main")
        self.git("clone", "-q", "--depth=2", "--branch=preview", self.origin.as_uri(),
                 str(self.repo))
        self.assertEqual(self.git("rev-parse", "--is-shallow-repository", here=True), "true")
        self.assertEqual(self.git("rev-parse", "HEAD^2", here=True), self.head)

    def git(self, *args, here=False):
        return subprocess.run(
            ["git", "-c", "user.name=test", "-c", "user.email=t@example.org",
             "-c", "commit.gpgsign=false", *args], cwd=self.repo if here else self.origin,
            check=True, text=True, capture_output=True).stdout.strip()

    def commit(self, path, text):
        (self.origin / path).write_text(text + "\n")
        self.git("add", ".")
        self.git("commit", "-qm", text)
        return self.git("rev-parse", "HEAD")

    def step(self, step, **extra):
        self.out.write_text("")
        env = dict(os.environ, PR_HEAD=self.head, GITHUB_OUTPUT=str(self.out),
                   PATH=str(self.tmp), GH_TOKEN="fixture", API_STATUS="0",
                   GITHUB_RUN_ID="81", GITHUB_REPOSITORY="org/repo",
                   GITHUB_STEP_SUMMARY=str(self.tmp / "summary"),
                   GITHUB_SHA=self.original, GITHUB_EVENT_NAME="pull_request",
                   GITHUB_BASE_REF="main", GITHUB_RUN_ATTEMPT="2",
                   RUNNER_TEMP=str(self.tmp), TMPDIR=str(self.tmp), GIT_ALLOW_PROTOCOL="file")
        env.update(extra)
        return subprocess.run(["bash", "-e", "-c", step["run"]], cwd=self.repo, env=env,
                              text=True, capture_output=True)

    def test_new_main_and_original_head_are_the_verified_parents_and_the_planner_uses_them(self):
        self.checkout()
        # Both the old merge ref and the latest tip of the topic are wrong.
        self.git("checkout", "-q", "topic")
        self.commit("note.md", "unreviewed")
        self.git("checkout", "-q", "main")
        for i in range(35):
            newest = self.commit("new", str(i))
        result = self.step(self.refresh)
        self.assertEqual(result.returncode, 0, result.stderr)
        merge = self.git("rev-parse", "HEAD", here=True)
        self.assertEqual(self.out.read_text(), f"merge={merge}\n")
        self.assertEqual(self.git("show", "-s", "--format=%P", "HEAD", here=True),
                         f"{newest} {self.head}")
        self.assertEqual(self.git("diff", "--name-only", "HEAD^1", "HEAD", here=True), "note.md")
        self.assertEqual(self.git("status", "--porcelain", here=True), "")
        self.assertEqual((self.repo / "new").read_text(), "34\n")
        self.assertEqual((self.repo / "note.md").read_text(), "reviewed\n")
        self.assert_planned(self.step(self.plan, REFRESHED_MERGE=merge), newest)

    def assert_planned(self, planned, newest):
        self.assertEqual(planned.returncode, 0, planned.stderr)
        self.assertIn(f"planning with scripts/ci_fast_scope.py from {newest}", planned.stdout)
        self.assertIn("tier=none", self.out.read_text().splitlines())
        self.assertFalse((self.tmp / "requests").exists())

    def test_base_planner_reads_the_run_and_reports_the_first_success(self):
        self.checkout("Cargo.toml", '[workspace]\nmembers = ["crates/*"]\nresolver = "2"')
        newest = self.commit("new", "new main")
        refreshed = self.step(self.refresh)
        self.assertEqual(refreshed.returncode, 0, refreshed.stderr)
        merge = self.out.read_text().strip().removeprefix("merge=")
        summary = self.tmp / "summary"
        summary.write_text("earlier step\n")
        attempt = {"repository": {"full_name": "org/repo"}, "id": 81, "run_attempt": 1,
                   "event": "pull_request", "head_sha": self.head, "status": "completed",
                   "path": ".github/workflows/ci-fast.yml@refs/pull/7/merge", "conclusion": "success"}
        (self.tmp / "attempt-2").write_text(json.dumps(dict(attempt, run_attempt=2)))
        for status, tier in [("1", "full"), ("0", "quick")]:
            with self.subTest(status=status):
                requests = self.tmp / "requests"
                requests.write_text("")
                # A failed API call can still print a well-formed response.
                first = attempt if status == "1" else dict(attempt, conclusion="failure")
                (self.tmp / "attempt-1").write_text(json.dumps(first))
                result = self.step(self.plan, REFRESHED_MERGE=merge, GITHUB_RUN_ATTEMPT="4",
                                   API_STATUS=status)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f"planning with scripts/ci_fast_scope.py from {newest}", result.stdout)
                self.assertIn(f"tier={tier}", self.out.read_text().splitlines())
                expected = ["api", "-X", "GET", "repos/org/repo/actions/runs/81/attempts/1"]
                if tier == "full":
                    self.assertEqual(summary.read_text(), "earlier step\n")
                else:
                    expected += ["api", "-X", "GET", "repos/org/repo/actions/runs/81/attempts/2"]
                    reason = ("ci-fast repeat after attempt 2 passed the full plan for this head. "
                              "Running quick tests with full Clippy on current main.")
                    self.assertEqual(summary.read_text().splitlines(), ["earlier step", reason])
                    self.assertIn(reason, result.stdout.splitlines())
                self.assertEqual(requests.read_text().splitlines(), expected)

    def shared_test_passes(self):
        return subprocess.run([sys.executable, "scripts/shared.py"], cwd=self.repo,
                              capture_output=True).returncode == 0

    def test_a_name_that_main_changed_in_a_file_of_the_pull_request_fails_the_rerun_only(self):
        """The real case: both are green alone, Git sees no conflict, and together they fail."""
        self.commit("scripts/shared.py", shared_test("old name"))
        self.checkout("scripts/shared.py", shared_test("old name", 'assert "old name" in NAMES'))
        self.commit("scripts/shared.py", shared_test("new name"))
        self.assertTrue(self.shared_test_passes(), "the original merge is green")
        result = self.step(self.refresh)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.shared_test_passes())

    def test_a_rerun_after_the_fix_of_main_passes(self):
        self.commit("scripts/shared.py", shared_test("new name", 'assert "old name" in NAMES'))
        self.checkout()
        self.assertFalse(self.shared_test_passes(), "main broke the original merge")
        self.commit("scripts/shared.py", shared_test("new name", 'assert "new name" in NAMES'))
        result = self.step(self.refresh)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(self.shared_test_passes())

    def test_conflict_is_a_failed_step(self):
        self.checkout()
        self.commit("note.md", "different change to the same line")
        self.assertNotEqual(self.step(self.refresh).returncode, 0)
        self.assertEqual(self.out.read_text(), "")

    def test_a_new_main_without_a_common_history_fails(self):
        self.checkout()
        self.git("checkout", "--orphan", "replacement")
        self.commit("unrelated", "replacement")
        self.git("branch", "-M", "main")
        result = self.step(self.refresh)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Cannot verify the merge base", result.stderr)
        self.assertEqual(self.out.read_text(), "")

    def test_an_unverified_head_or_unreadable_main_fails(self):
        self.checkout()
        for wrong in ("", "topic", self.original, "a" * 40):
            with self.subTest(head=wrong):
                self.assertNotEqual(self.step(self.refresh, PR_HEAD=wrong).returncode, 0)
                self.assertEqual(self.out.read_text(), "")
        self.git("branch", "-m", "away")
        self.assertNotEqual(self.step(self.refresh).returncode, 0)
        self.assertEqual(self.out.read_text(), "")


class SideRerun(Rerun):
    """The same over the steps of docs-quality.yml, whose plan is that of side_checks.py."""

    steps = staticmethod(side_steps)
    test_base_planner_reads_the_run_and_reports_the_first_success = None

    def assert_planned(self, planned, newest):
        self.assertEqual(planned.returncode, 0, planned.stderr)
        self.assertIn("1 changed path(s); sets: docs", planned.stdout)
        plan = json.loads((self.tmp / "side-checks.json").read_text())
        self.assertEqual(plan, {"everything": "", "paths": ["note.md"], "deletes": False})
        # Without the new merge the plan cannot know what the pull request changes.
        self.assertIn("Everything runs", self.step(self.plan).stdout)


class Wiring(unittest.TestCase):
    """The required check's file, and the file that runs the same suite after the merge."""

    def setUp(self):
        self.text = GATE_FILE.read_text()
        self.workflow = yaml.safe_load(self.text)
        self.jobs = self.workflow["jobs"]
        self.gate = self.jobs["ci-fast"]
        self.main_text = MAIN_FILE.read_text()
        self.main = yaml.safe_load(self.main_text)

    def test_the_required_check_is_one_job_that_cannot_be_skipped(self):
        """A skipped check-run reads as SATISFIED to branch protection, and GitHub
        documents that on cancellation it re-evaluates a RUNNING job's `if:` and keeps the job
        whose condition is still true — so `if: always()` would also hold a runner for
        every superseded push. A job with no condition at all has neither property."""
        self.assertEqual(list(self.jobs), ["ci-fast"])
        self.assertEqual(self.gate.get("name"), "ci-fast")
        self.assertNotIn("if", self.gate)
        self.assertNotIn("needs", self.gate)
        self.assertNotIn("concurrency", self.gate)
        # The only swallowed step is the non-blocking formatter.
        swallowing = [s.get("name") for s in self.gate["steps"] if s.get("continue-on-error")]
        self.assertEqual(set(swallowing),
                         {"rustfmt (non-blocking until the workspace reformat lands)"})
        self.assertNotIn("needs.", self.text)
        self.assertEqual(self.workflow["permissions"], {"contents": "read"})
        self.assertEqual(self.gate["permissions"], {"contents": "read", "actions": "read"})

    def test_only_a_pull_request_rerun_refreshes_after_checkout_before_the_plan(self):
        checkout, refresh, plan = self.gate["steps"][:3]
        self.assertRegex(checkout["uses"], r"^actions/checkout@[0-9a-f]{40}$")
        self.assertEqual(checkout["with"]["fetch-depth"], 2)
        self.assertEqual(refresh["name"], "A re-run tests main as it is now")
        self.assertEqual(refresh["id"], "refresh")
        self.assertEqual(refresh["if"], "github.event_name == 'pull_request' && github.run_attempt > 1")
        self.assertEqual(refresh["env"], {"PR_HEAD": "${{ github.event.pull_request.head.sha }}"})
        self.assertEqual(self.text.count("github.event_name"), 1)
        self.assertEqual(plan["id"], "plan")
        self.assertEqual(plan["env"], {"REFRESHED_MERGE": "${{ steps.refresh.outputs.merge }}",
                                       "GH_TOKEN": "${{ github.token }}"})
        self.assertEqual([s.get("id") for s in self.gate["steps"]
                          if "GH_TOKEN" in s.get("env", {})], ["plan"])
        for scope in (self.workflow, self.gate):
            self.assertNotIn("GH_TOKEN", scope.get("env", {}))

    def test_docs_quality_refreshes_with_the_same_step(self):
        checkout, refresh, scope = side_steps()[:3]
        self.assertRegex(checkout["uses"], r"^actions/checkout@[0-9a-f]{40}$")
        self.assertEqual(checkout["with"], {"persist-credentials": False, "fetch-depth": 2})
        self.assertEqual(refresh, self.gate["steps"][1])
        self.assertEqual(refresh["run"], "bash scripts/ci-refresh-merge.sh")
        self.assertEqual(scope["id"], "scope")
        self.assertEqual(scope["env"], {"REFRESHED_MERGE": "${{ steps.refresh.outputs.merge }}"})

    def test_the_merge_queue_knows_the_step_and_the_jobs_by_their_names(self):
        folder = ci_fast_scope.ROOT / "scripts/merge"
        with patch.object(sys, "path", [str(folder), *sys.path]):
            queue = runpy.run_path(str(folder / "merge_queue.py"))
        jobs = yaml.safe_load(SIDE_FILE.read_text())["jobs"]
        self.assertEqual(queue["REFRESH"], self.gate["steps"][1]["name"])
        self.assertEqual(queue["JOBS"], {"ci-fast": self.gate["name"],
                                         "docs-quality": jobs["quick-gates"]["name"]})

    def test_each_file_is_reached_by_its_own_events_only(self):
        gate = self.workflow.get("on", self.workflow.get(True))
        self.assertEqual(sorted(gate), ["merge_group", "pull_request", "push"])
        # The queue pushes a batch there (scripts/merge/batch.py), and nothing else starts one.
        self.assertEqual(gate["push"], {"branches": ["claude/merge-batch-*"]})
        folder = ci_fast_scope.ROOT / "scripts/merge"
        with patch.object(sys, "path", [str(folder), *sys.path]):
            batch = runpy.run_path(str(folder / "batch.py"))
        self.assertEqual(batch["BRANCH"], "claude/merge-batch-")
        for file in (ci_fast_scope, side_checks):
            self.assertEqual(file.BATCHES, "refs/heads/" + batch["BRANCH"])
        side = yaml.safe_load(SIDE_FILE.read_text())
        self.assertEqual(side.get("on", side.get(True))["push"], gate["push"])
        self.assertEqual(gate["pull_request"]["types"], ["opened", "synchronize", "reopened"])
        main = self.main.get("on", self.main.get(True))
        self.assertEqual(sorted(main), ["workflow_dispatch"])  # see ci/post-merge.toml
        self.assertEqual(sorted(self.main["jobs"]), sorted(MAIN_JOBS))

    def test_neither_file_puts_a_second_check_called_ci_fast_on_a_commit(self):
        """Two check-runs of the required name on one commit let one shadow the other;
        branch protection names a CONTEXT, not a workflow."""
        named = [f"{path.name}:{job_id}"
                 for path, doc in ((GATE_FILE, self.workflow), (MAIN_FILE, self.main))
                 for job_id, job in doc["jobs"].items()
                 if (job.get("name") or job_id) == "ci-fast"]
        self.assertEqual(named, ["ci-fast.yml:ci-fast"])

    def test_main_has_no_job_level_event_condition_left(self):
        """Every job in that file runs on the push; a condition would be dead weight that
        could come back as a skipped check."""
        for job_id, job in self.main["jobs"].items():
            with self.subTest(job_id):
                self.assertNotIn("if", job)

    def test_the_guard_step_runs_exactly_the_declared_guard_suites(self):
        """One of them is the wiring test for the detached evaluator's own path list,
        whose rustdoc legs left this file for ci-main.yml (pinned there)."""
        guards = next(s for s in self.gate["steps"]
                      if s.get("name") == "The selection's own guards")
        self.assertEqual(
            re.findall(r"python3 -m unittest ([\w. ]+)", guards["run"])[0].split(),
            list(ci_fast_scope.GUARD_SUITES))
        self.assertNotIn("zk-exact-setup", self.text)
        self.assertIn("zk-exact-setup", self.main_text)

    def test_no_cargo_runs_before_the_plan_says_the_diff_touches_rust(self):
        """Requirement: a diff with no Rust effect installs no toolchain, restores no
        cache and runs no cargo."""
        seen_plan = False
        for step in self.gate["steps"]:
            name = step.get("name") or step.get("uses", "")
            if step.get("id") == "plan":
                seen_plan = True
                continue
            body = str(step.get("run", "")) + str(step.get("uses", ""))
            touches_rust = ("cargo " in body or "rust-cache" in body
                            or "install-action" in body)
            if not touches_rust:
                continue
            with self.subTest(step=name):
                self.assertTrue(seen_plan, "runs cargo before the plan step")
                self.assertNotEqual(str(step.get("if", "")), "",
                                    "every cargo step must be gated on the plan")

    def test_a_diff_with_no_rust_effect_runs_only_cheap_steps(self):
        """Requirement 5, read off the file: what is left for a prose diff must be the
        checkout and the plan — no cargo, no cache."""
        values = ci_fast_scope.outputs(
            ci_fast_scope.Plan("none", False, "prose", paths=["docs/x.md"]))
        for step in self.gate["steps"]:
            if not would_run(step, values):
                continue
            body = str(step.get("run", "")) + str(step.get("uses", ""))
            with self.subTest(step=step.get("name") or step.get("uses")):
                for expensive in ("cargo ", "rust-cache", "install-action"):
                    self.assertNotIn(expensive, body)

    def test_the_plan_is_made_by_the_base_commits_planner_in_isolated_mode(self):
        """The rules that decide what a pull request must run are not the pull request's
        own to rewrite, and nothing in the working tree may be on their import path."""
        plan = next(s for s in self.gate["steps"] if s.get("id") == "plan")
        run = plan["run"]
        self.assertIn("git archive", run)
        self.assertIn("HEAD^1", run)
        self.assertIn("python3 -I", run)
        self.assertIn("--everything", run, "no base copy must fall back to the whole set")
        # By NAME, not the whole of `scripts/`: what the planner imports is this short
        # list, and nothing else from that directory can reach its import path.
        archived = re.search(r"git archive \"\$base\" ([^|\\]+)", run)[1].split()
        self.assertEqual(sorted(archived),
                         [".config", "ci", "scripts/ci_fast_scope.py", "scripts/ci_select.py"])
        checkout = next(s for s in self.gate["steps"] if "actions/checkout" in str(s.get("uses")))
        self.assertGreaterEqual(int(checkout["with"]["fetch-depth"]), 2)

    def test_the_planner_imports_only_what_the_plan_step_extracts(self):
        """An import the extraction leaves out would make the base copy crash on every
        pull request, and the fallback would then be the only planner that ever runs."""
        source = (ci_fast_scope.ROOT / "scripts/ci_fast_scope.py").read_text()
        imported = {f"scripts/{name}.py" for name in
                    re.findall(r"^(?:import|from) (\w+)", source, re.MULTILINE)
                    if (ci_fast_scope.ROOT / f"scripts/{name}.py").is_file()}
        run = next(s for s in self.gate["steps"] if s.get("id") == "plan")["run"]
        archived = set(re.search(r"git archive \"\$base\" ([^|\\]+)", run)[1].split())
        self.assertEqual(imported - archived, set())
        self.assertIn("scripts/ci_fast_scope.py", archived)

    def _run_plan_step(self, base_planner: str | None,
                       reads_absent: bool = False, change=None) -> tuple[int, dict[str, str]]:
        """Execute the real plan step on a two-parent merge whose base has `base_planner`.

        With `reads_absent`, the copied workflow also reads an output no planner writes.
        `change` edits the branch's tree before it is committed.
        """
        run = next(s for s in self.gate["steps"] if s.get("id") == "plan")["run"]
        with tempfile.TemporaryDirectory() as tmp:
            repo, temp = Path(tmp, "repo"), Path(tmp, "temp")
            temp.mkdir()

            def git(*args):
                subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.org",
                                "-c", "commit.gpgsign=false", *args],
                               cwd=repo, check=True, capture_output=True)

            def tree(planner):
                for rel in ("scripts", "ci", ".config", ".github/workflows"):
                    shutil.copytree(ci_fast_scope.ROOT / rel, repo / rel, dirs_exist_ok=True,
                                    ignore=shutil.ignore_patterns("__pycache__", "node_modules"))
                if reads_absent:
                    with (repo / ".github/workflows/ci-fast.yml").open("a") as fh:
                        fh.write("# ${{ steps.plan.outputs.absent }}\n")
                target = repo / "scripts/ci_fast_scope.py"
                if planner is None:
                    target.unlink()
                elif planner:
                    target.write_text(planner)

            repo.mkdir()
            git("init", "-q", "-b", "main")
            tree(base_planner)
            git("add", "-A")
            git("commit", "-qm", "base")
            git("checkout", "-qb", "change")
            tree("")
            (repo / "note.md").write_text("x")
            if change:
                change(repo)
            git("add", "-A")
            git("commit", "-qm", "change")
            git("checkout", "-q", "main")
            git("merge", "-q", "--no-ff", "-m", "merge", "change")
            out = temp / "output"
            out.write_text("")
            env = dict(os.environ, RUNNER_TEMP=str(temp), GITHUB_OUTPUT=str(out),
                       GITHUB_EVENT_NAME="merge_group")
            done = subprocess.run(["bash", "-e", "-c", run], cwd=repo, env=env,
                                  capture_output=True, text=True)
            return done.returncode, dict(line.split("=", 1)
                                         for line in out.read_text().splitlines())

    @staticmethod
    def _marked(crash: bool = False) -> str:
        """This planner, with a marker proving which copy of it wrote a plan — and, with
        `crash`, unable to plan a diff while still able to emit the whole set."""
        source = (ci_fast_scope.ROOT / "scripts/ci_fast_scope.py").read_text()
        marked = source.replace('"tier": ', '"from_base": "yes", "tier": ', 1)
        assert marked != source
        if crash:
            signature = "def plan(root: Path = ROOT, base: str | None = None) -> Plan:\n"
            assert signature in marked
            marked = marked.replace(signature, signature + "    raise SystemExit(7)\n", 1)
        return marked

    def test_which_planner_decides_in_every_shape_the_base_can_be_in(self):
        """An unset output skips its step, so a plan missing one is refused whole — and
        only THIS branch's copy can know an output this branch adds. A base copy that
        FAILS is not one that found nothing to do (S1): it is rerun for the whole set
        against its own tables, and if even that fails the job fails. Never green with
        nothing run."""
        speaks_old = ("import os\n"
                      "open(os.environ['GITHUB_OUTPUT'], 'a').write('affected=x\\nany=true\\n')\n")
        cases = (("the base copy decides", self._marked(), 0, "yes"),
                 ("it cannot plan this change", self._marked(crash=True), 0, "yes"),
                 ("it leaves an output out", speaks_old, 0, None),
                 ("there is none", None, 0, None),
                 ("it cannot run at all", "raise SystemExit(3)\n", 1, None))
        for label, planner, code, from_base in cases:
            with self.subTest(label):
                got, values = self._run_plan_step(planner)
                self.assertEqual(got, code)
                if code:
                    self.assertEqual(values, {})
                    continue
                self.assertEqual(values.get("tier"), "full")
                self.assertEqual(values.get("from_base"), from_base)
                self.assertNotIn("any", values, "nothing of a refused plan may leak")
                self.assertEqual((values["zk_exact"], values["zkrdf"]), ("true", "true"))
                ran = {s.get("name") for s in self.gate["steps"] if would_run(s, values)}
                self.assertEqual(set(REAL_WORK) - ran, set())

    def test_the_rerun_uses_the_bases_tables_and_the_changes_crates(self):
        """The base planner's second attempt: the merged slow list is what it could not
        read, so that comes from the base, and the crates come from the merge."""
        def change(repo: Path) -> None:
            (repo / ".config/nextest.toml").write_text("[sparq.slow-tests]\n")
            (repo / "crates/sparq-policy").mkdir(parents=True)
            (repo / "crates/sparq-policy/Cargo.toml").write_text(
                '[package]\nname = "sparq-policy"\n')
        self.assertNotIn("sparq-policy", ci_fast_scope.EVERYTHING)
        code, values = self._run_plan_step(self._marked(), change=change)
        self.assertEqual((code, values.get("from_base")), (0, "yes"))
        self.assertIn("-p sparq-policy", values["packages"])
        self.assertEqual(values["slow"], ci_fast_scope.slow_filterset())

    def test_a_job_that_may_test_the_noir_crates_has_the_tools_or_says_it_does_not(self):
        """Their live tests fail without nargo and bb unless the workflow declares that.
        This job tests whichever crate a pull request changes, so it reaches them."""
        # The exact prover is native and does not invoke Noir.
        self.assertEqual([c for c in ci_fast_scope.EVERYTHING if re.match(r"sparq-zk(-|$)", c)],
                         ["sparq-zk-exact"])
        name = "SPARQ_ZK_ALLOW_MISSING_TOOLCHAIN"
        reaches = re.compile(r"cargo (?:nextest run|test)\b[^\n]*"
                             r"(?:--workspace|-p sparq-zk(?:-compose|-query)?\s|"
                             r"steps\.plan\.outputs\.packages|matrix\.)")
        found = set()
        for path in sorted(GATE_FILE.parent.glob("*.yml")):
            text = path.read_text()
            joined = re.sub(r"\\\n\s*", " ", text)
            lines = "\n".join(line for line in joined.splitlines()
                              if not line.lstrip().startswith("#"))
            if not reaches.search(lines):
                continue
            found.add(path.name)
            with self.subTest(path.name):
                declared = str((yaml.safe_load(text).get("env") or {}).get(name)) == "1"
                self.assertNotEqual(declared, "noirup" in lines,
                                    "exactly one of: install the tools, declare them missing")
        self.assertLessEqual({"ci-fast.yml", "ci.yml", "zk-toolchain.yml"}, found)

    def test_an_output_no_planner_writes_fails_the_job(self):
        """The belt to that test's braces: when even this branch's copy leaves out a name
        this file reads, the last resort is a red check, not a green one with the steps
        that name it silently skipped."""
        code, _values = self._run_plan_step(self._marked(), reads_absent=True)
        self.assertNotEqual(code, 0)

    def test_the_gate_restores_a_cache_that_main_actually_saves(self):
        """rust-cache keys carry the JOB id unless a shared key is given, and the saving
        job now lives in another FILE — which the key does not include, so the two still
        meet. Without the shared key nothing the gate restores could ever be written."""
        gate_cache = next(s for s in self.gate["steps"] if "rust-cache" in str(s.get("uses", "")))
        key = gate_cache["with"]["shared-key"]
        savers = [f"{name}:{job_id}" for name, doc in (("ci-fast.yml", self.workflow),
                                                      ("ci-main.yml", self.main))
                  for job_id, job in doc["jobs"].items()
                  if any(s.get("with", {}).get("shared-key") == key
                         for s in job["steps"] if "rust-cache" in str(s.get("uses", "")))]
        self.assertEqual(sorted(savers), ["ci-fast.yml:ci-fast", "ci-main.yml:test"])
        # …and that saver must build every leg the gate can run, or a pull request pays
        # for a cold build of whatever it did not.
        warm = next(s for s in self.main["jobs"]["test"]["steps"]
                    if str(s.get("name", "")).startswith("Warm the required job's cache"))
        for command in ("-p sparq-conformance", "-p sparq-zkrdf", "-p sparq-reason"):
            with self.subTest(command):
                self.assertIn(command, warm["run"])
        # clippy's workspace-member artefacts come from clippy-driver, so the test build
        # above leaves none behind: every clippy line the gate can run must be warmed by
        # the same command the `lint` job uses, or the fingerprints will not match.
        lint_clippy = [s["run"].strip() for s in self.main["jobs"]["lint"]["steps"]
                       if str(s.get("run", "")).strip().startswith("cargo clippy")]
        self.assertTrue(lint_clippy)
        for command in lint_clippy:
            with self.subTest(command):
                self.assertIn(command, warm["run"])

    def test_every_cache_step_in_both_files_saves_on_main_only(self):
        for name, doc in (("ci-fast.yml", self.workflow), ("ci-main.yml", self.main)):
            for job_id, job in doc["jobs"].items():
                for step in job["steps"]:
                    if "rust-cache" not in str(step.get("uses", "")):
                        continue
                    with self.subTest(workflow=name, job=job_id):
                        self.assertEqual(step["with"]["save-if"],
                                         "${{ github.ref == 'refs/heads/main' }}")

    def _scripts_the_job_runs(self) -> dict[str, str]:
        """Every script a step of the required job runs, mapped to that step's name.

        DERIVED FROM THE WORKFLOW, and followed through whatever those scripts source,
        call or import (the call forms only — a mention in a comment or in a path list is
        not an input), so a step that starts running a new script cannot fall behind.
        """
        found: dict[str, str] = {}
        pending: list[tuple[str, str]] = []
        for step in self.gate["steps"]:
            name = step.get("name") or str(step.get("uses"))
            run = str(step.get("run", ""))
            # `-m unittest scripts.tests.x` names a module by its import path.
            for module in re.findall(r"\bscripts\.tests\.(\w+)", run):
                pending.append((f"scripts/tests/{module}.py", name))
            pending += [(s, name) for s in re.findall(r"\bscripts/[\w./-]*\w", run)]
        while pending:
            script, step = pending.pop()
            if script in found or not (ci_fast_scope.ROOT / script).is_file():
                continue
            found[script] = step
            body = (ci_fast_scope.ROOT / script).read_text(encoding="utf-8", errors="replace")
            nested = {m for groups in re.findall(
                r"""(?x)
                    (?:^|\s)(?:source|\.)\s+"?[^"\s]*?(scripts/[\w./-]+)
                  | (?:python3?|bash|sh)\s+"?(scripts/[\w./-]+)
                  | (?:^|\s)\./(scripts/[\w./-]+)""", body, re.MULTILINE)
                for m in groups if m}
            for name in re.findall(r"^\s*(?:import|from) (\w+)", body, re.MULTILINE):
                for candidate in (Path(script).parent / f"{name}.py",
                                  Path("scripts") / f"{name}.py"):
                    if (ci_fast_scope.ROOT / candidate).is_file():
                        nested.add(candidate.as_posix())
            pending += [(s, step) for s in sorted(nested)]
        return found

    def test_a_diff_confined_to_a_script_this_job_runs_still_runs_it(self):
        """The property, stated directly: for every script the required job runs, a pull
        request that changes only that script must still reach the step that runs it.
        Otherwise the script would wave through the change to itself."""
        scripts = self._scripts_the_job_runs()
        self.assertIn("scripts/ci_fast_scope.py", scripts)      # the derivation found work
        self.assertIn("scripts/lib/fetch-retry.sh", scripts)    # ...transitively, too
        self.assertIn("scripts/check-nextest-slow-list.py", scripts)
        self.assertIn("scripts/ci-refresh-merge.sh", scripts)
        for script, step in sorted(scripts.items()):
            if step == self.gate["steps"][1]["name"]:
                # No first attempt refreshes. The guards run this script (see Rerun).
                step = "The selection's own guards"
            with self.subTest(script):
                with patch.object(ci_fast_scope, "_diff", lambda *_: ("base", [script])), \
                        patch.dict(os.environ, {"GITHUB_EVENT_NAME": "pull_request",
                                                "GITHUB_BASE_REF": "main"}):
                    p = ci_fast_scope.plan(ci_fast_scope.ROOT)
                self.assertIn(step, steps_that_run(ci_fast_scope.outputs(p)),
                              f"a diff confined to {script} would not run it")

    def test_the_test_runner_version_is_pinned_wherever_it_is_installed(self):
        """.config/nextest.toml carries a table nextest does not define and a profile
        whose default-filter must intersect `-E`; both are version properties."""
        tools = [s["with"]["tool"]
                 for doc in (self.workflow, self.main)
                 for job in doc["jobs"].values() for s in job["steps"]
                 if "install-action" in str(s.get("uses", ""))
                 and "nextest" in str(s.get("with", {}).get("tool", ""))]
        self.assertTrue(tools)
        self.assertEqual(len(set(tools)), 1, f"the runner version differs between jobs: {tools}")
        self.assertRegex(tools[0], r"^nextest@\d+\.\d+\.\d+$")

    def test_the_lws_server_is_linted_and_tested_with_its_saml_suite(self):
        """One build then runs the crate's tests and every test the feature adds, and main
        runs the suite both ways. A command line that names other packages or features than
        the one before it resolves other features and compiles the crates again."""
        feature = "sparq-lws-core/authn-saml"
        values = ci_fast_scope.outputs(ci_fast_scope.everything("why"))
        self.assertEqual(values["features"], f"--features {feature}")
        self.assertEqual(values["clippy_features"], f"--features {feature}")
        without = ci_fast_scope.outputs(
            ci_fast_scope.Plan("full", True, "", ["sparq-cli"], ["sparq-cli"]))
        self.assertEqual((without["features"], without["clippy_features"]), ("", ""),
                         "cargo refuses a feature of a package the command does not name")
        # The quick tier lints the closure and tests the changed crates only.
        quick = ci_fast_scope.outputs(ci_fast_scope.Plan(
            "quick", True, "", ["sparq-engine"], ["sparq-engine", "sparq-lws-core"]))
        self.assertEqual((quick["features"], quick["clippy_features"]),
                         ("", f"--features {feature}"))
        build = "${{ steps.plan.outputs.packages }} ${{ steps.plan.outputs.features }}"
        for step in self.gate["steps"]:
            run = str(step.get("run", ""))
            with self.subTest(step=step.get("name")):
                if "nextest run" in run and "-p sparq-zk-exact" not in run:
                    self.assertIn(f"{build} --tests ", run)
                if "cargo test ${{" in run:
                    self.assertIn(build.replace("packages", "doc_packages"), run)
        lint = [s for s in self.gate["steps"] if "outputs.clippy }}" in str(s.get("run", ""))]
        self.assertEqual(lint[0]["run"], "cargo clippy ${{ steps.plan.outputs.clippy }} "
                         "${{ steps.plan.outputs.clippy_features }} --all-targets -- -D warnings")
        # The build without the suite: linted here, tested on main.
        self.assertNotIn("features", lint[1]["run"])
        self.assertIn("--lib --bins", lint[1]["run"])
        self.assertEqual(lint[1]["if"], "steps.plan.outputs.lws_default == 'true'")
        main = [s["run"] for s in self.main["jobs"]["test"]["steps"]
                if "cargo nextest run" in str(s.get("run", ""))]
        self.assertTrue(any("$CORE_CRATES" in run and "authn-saml" not in run for run in main))
        self.assertTrue(any("-p sparq-lws-core --features authn-saml" in run for run in main))

    def test_the_core_crate_set_cannot_drift_from_the_selector(self):
        env = self.main["env"]["CORE_CRATES"].split()
        self.assertEqual([c for flag, c in zip(env, env[1:]) if flag == "-p"],
                         ci_fast_scope.CORE_CRATES)
        self.assertNotIn("CORE_CRATES", self.text,
                         "the required job takes its package set from the plan")

    def test_the_ratchet_and_its_floor_are_unchanged_in_both_shapes(self):
        """The conformance block is duplicated between the required job and main's own
        job; the command and the floor must be identical in both."""
        runs = [s["run"] for doc in (self.workflow, self.main)
                for job in doc["jobs"].values() for s in job["steps"]
                if "RATCHET=" in str(s.get("run", ""))]
        self.assertEqual(len(runs), 2)
        self.assertEqual(runs[0], runs[1])
        self.assertIn("RATCHET=1229", runs[0])
        suites = [s["run"] for doc in (self.workflow, self.main)
                  for job in doc["jobs"].values() for s in job["steps"]
                  if "sparq-conformance --bin sparq-conformance" in str(s.get("run", ""))]
        self.assertEqual(len(suites), 2)
        self.assertEqual(suites[0], suites[1])

    def test_the_quick_tier_selects_the_quick_profile_and_the_full_tier_ci(self):
        step = next(s for s in self.gate["steps"] if s.get("name") == "Tests (nextest)")
        self.assertIn("--profile ${{ steps.plan.outputs.profile }}", step["run"])
        self.assertEqual(step["env"]["FILTERSET"], "${{ steps.plan.outputs.filterset }}")
        self.assertIn('-E "$FILTERSET"', step["run"])

    def test_exact_step_uses_only_the_deferred_names(self):
        checker = ci_fast_scope.ROOT / "scripts/check-exact-tests.py"
        names = runpy.run_path(str(checker))["DEFERRED"]
        self.assertTrue(names)
        self.assertEqual(len(names), len(set(names)))
        self.assertFalse({"tests::e2e", "tests::checks::checked_exchange"} & set(names))
        expression = subprocess.check_output([sys.executable, str(checker), "pr-filter"], text=True)
        self.assertEqual(expression.strip(), "not (" + " + ".join(f"test(={n})" for n in names) + ")")

        step, = [s for s in self.gate["steps"] if "sparq-zk-exact" in s.get("run", "")]
        self.assertEqual(step["if"], "steps.plan.outputs.zk_exact == 'true'")
        self.assertEqual(step["run"].splitlines(), [
            "filterset=$(python3 scripts/check-exact-tests.py pr-filter)",
            'cargo nextest run --locked -p sparq-zk-exact --profile ci --retries 0 --no-fail-fast -E "$filterset"',
        ])
        local = ci_fast_scope._local_commands(ci_fast_scope.outputs(ci_fast_scope.everything("why")))
        self.assertIn(" && ".join(step["run"].splitlines()), local)

    def test_deferred_tests_exist_and_must_pass_after_merge(self):
        """Follow the crate's file and inline modules without invoking Cargo.

        The full-suite checker also requires the compiled name, so a cfg change
        or an ignored test cannot get past the post-merge run.
        """
        root = ci_fast_scope.ROOT
        checker = runpy.run_path(str(root / "scripts/check-exact-tests.py"))
        for name in checker["DEFERRED"]:
            with self.subTest(name=name):
                self.assertIn(name, checker["SUITES"]["native"])
                directory = root / "crates/sparq-zk-exact/src"
                source = (directory / "lib.rs").read_text()
                *modules, function = name.split("::")
                for module in modules:
                    self.assertRegex(module, r"^\w+$")
                    decl = re.search(rf"(?m)^([ \t]*)(?:pub(?:\(\w+\))? )?mod {module}\s*([;{{])", source)
                    self.assertIsNotNone(decl, module)
                    directory /= module
                    if decl[2] == ";":
                        source = directory.with_suffix(".rs").read_text()
                    else:
                        source = source[decl.end():].split("\n" + decl[1] + "}", 1)[0]
                self.assertRegex(source, rf"(?m)^\s*#\[test\]\s+fn {re.escape(function)}\(")

    def test_the_full_exact_suites_accept_no_missing_or_ignored_test(self):
        checker = ci_fast_scope.ROOT / "scripts/check-exact-tests.py"
        names = runpy.run_path(str(checker))["SUITES"]["ordered-json"]
        good = [f"test {name} ... ok" for name in names]
        summary = f"test result: ok. {len(names)} passed; 0 failed; 0 ignored"
        for lines, code in (
            ([*good, summary], 0),
            ([*good[1:], summary], 1),
            (good, 1),
            ([*good, "test another ... ignored, slow", summary], 1),
        ):
            with self.subTest(lines=lines):
                run = subprocess.run([sys.executable, str(checker), "ordered-json"], text=True,
                                     input="\n".join(lines) + "\n", capture_output=True)
                self.assertEqual(run.returncode, code)

    def test_nothing_swallowed_runs_before_a_step_that_gates(self):
        """A `continue-on-error` step that failed is recorded `conclusion: success`, so
        the steps after it still run — but that is the ONLY thing standing between a
        swallowed failure and a green check with no tests. The one swallowed step here is
        the non-blocking formatter, and it comes after everything that gates."""
        steps = self.gate["steps"]
        swallowed = [i for i, s in enumerate(steps) if s.get("continue-on-error")]
        gating = [i for i, s in enumerate(steps)
                  if re.search(r"cargo (clippy|nextest|test|run|doc) ", str(s.get("run", "")))]
        self.assertTrue(swallowed and gating)
        self.assertGreater(min(swallowed), max(gating))

    def test_the_slow_list_step_runs_exactly_what_the_main_leg_leaves_out(self):
        """And without a retry: a crash test that passes only sometimes is a finding."""
        step = next(s for s in self.gate["steps"]
                    if str(s.get("name", "")).startswith("Durable restart"))
        self.assertEqual(step["env"]["SLOW"], "${{ steps.plan.outputs.slow }}")
        self.assertIn('-E "$SLOW"', step["run"])
        self.assertIn("--profile ci --retries 0", step["run"])
        # It restarts a server on the port it just released, so nothing may run beside it.
        alone = [o for o in ci_fast_scope.tomllib.loads(
            (ci_fast_scope.ROOT / ".config/nextest.toml").read_text())["profile"]["ci"]["overrides"]
            if o.get("threads-required") == "num-test-threads"]
        self.assertEqual([o["filter"] for o in alone],
                         ["package(=sparq-lws-core) & binary(=lockdown)"])
        self.assertNotIn("--no-tests", step["run"], "an empty selection must be an error")
        values = ci_fast_scope.outputs(ci_fast_scope.everything("why"))
        self.assertEqual(values["slow"], ci_fast_scope.slow_filterset())
        self.assertTrue(values["filterset"].endswith(f" and not ({values['slow']})"))
        self.assertTrue(would_run(step, values))

    def test_the_full_differential_grid_runs_after_the_merge_and_not_before(self):
        """The largest differentials run a sample of their expensive cases by default and
        all of them only when this is set. The required check's budget is the reason it is
        unset there — on BOTH tiers, which docs/branch-protection.md records; every run
        after a merge sets it."""
        flag = "SPARQ_FULL_DIFFERENTIALS"
        self.assertNotIn(flag, self.text, "the pull-request check must not pay for the corners")
        for path in (MAIN_FILE, ci_fast_scope.ROOT / ".github/workflows/ci.yml"):
            with self.subTest(path.name):
                doc = yaml.safe_load(path.read_text())
                self.assertEqual(str(doc["env"][flag]), "1")

    def test_the_slow_list_still_runs_after_the_merge(self):
        """The dedicated step for the slow list must be in main's layout, not only in the
        required job's full tier. Its COMMAND is checked by check-nextest-slow-list.py."""
        names = [s.get("name") for job in self.main["jobs"].values() for s in job["steps"]]
        for entry in ci_fast_scope.slow_tests():
            with self.subTest(entry["filter"]):
                self.assertIn(entry["main_step"], names)


if __name__ == "__main__":
    unittest.main()
