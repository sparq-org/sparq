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
"""

import contextlib
import io
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path[:0] = [str(Path(__file__).resolve().parent), str(Path(__file__).resolve().parents[1])]
import ci_fast_scope  # noqa: E402
import ci_select  # noqa: E402
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()
GATE_FILE = ci_fast_scope.ROOT / ".github/workflows/ci-fast.yml"
MAIN_FILE = ci_fast_scope.ROOT / ".github/workflows/ci-main.yml"
#: The per-job layout, which now lives in a file of its own.
MAIN_JOBS = ["lint", "test", "test-zkrdf", "test-reason", "conformance",
             "evaluator-docs", "test-backing"]
#: Steps whose absence means the check reported without doing the work it claims.
REAL_WORK = ("clippy (deny warnings, affected and changed crates)", "Tests (nextest)")
CRATES = ["core", "engine", "server"]


def metadata(root: Path) -> dict:
    """core <- engine <- server, a crate nothing depends on, and a vendored crate that
    only a registry crate depends on, so its dependents here are not visible."""
    deps = {"core": [], "engine": ["core"], "server": ["engine"], "leaf": [], "shim": []}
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


def would_run(step: dict, values: dict[str, str], docs_required: str = "false") -> bool:
    """Evaluate a step's `if:` the way the runner would, over the plan's real outputs.

    Anything this cannot resolve RAISES: a reader that quietly answered "true" for an
    expression it did not understand would make every test below vacuous.
    """
    condition = str(step.get("if", "")).strip()
    if not condition:
        return True
    expr = re.sub(r"!\s*cancelled\(\)", "True", condition)
    expr = re.sub(r"\bcancelled\(\)", "False", expr)
    expr = re.sub(r"\balways\(\)", "True", expr)
    expr = expr.replace("steps.docs.outputs.required", repr(docs_required))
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


def steps_that_run(values: dict[str, str]) -> list[str]:
    job = yaml.safe_load(GATE_FILE.read_text())["jobs"]["ci-fast"]
    return [step.get("name") or step.get("uses") for step in job["steps"]
            if would_run(step, values)]


class Plan(unittest.TestCase):
    """The Rust / tier decision, over a real two-parent test merge."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.git("init", "-q", "-b", "main")
        (self.root / "ci").mkdir()
        (self.root / "ci/path-ownership.toml").write_text(
            '[[map]]\npattern = "notes/**"\nsafe = true\nreason = "prose"\n')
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

    def make_merge(self, *paths: str) -> None:
        """Check out the merge GitHub tests: main moved on, the branch changed `paths`."""
        self.git("checkout", "-q", "-b", "pr")
        for path in paths:
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text("change\n")
        self.commit("change")
        self.git("checkout", "-q", "main")
        (self.root / "crates/core").mkdir(parents=True, exist_ok=True)
        (self.root / "crates/core/moved_on_main.rs").write_text("")
        self.commit("main moved")
        self.git("merge", "-q", "--no-ff", "-m", "merge", "pr")

    def plan(self, event: str = "pull_request", sha: str | None = None, base: str = "main"):
        env = {"GITHUB_EVENT_NAME": event, "GITHUB_BASE_REF": base,
               "GITHUB_SHA": sha or self.git("rev-parse", "HEAD")}
        with patch.dict(os.environ, env):
            return ci_fast_scope.plan(self.root)

    # -- the event ------------------------------------------------------------
    def test_every_event_but_a_pull_request_into_main_takes_everything(self):
        """The merge queue reaches this file too, and there it must run the whole set:
        the queue's commit is what lands, and nothing after it is required."""
        self.make_merge("crates/engine/src/lib.rs")
        self.assertEqual(self.plan().tier, "quick")
        for event in ("merge_group", "push", "workflow_dispatch", ""):
            with self.subTest(event):
                p = self.plan(event)
                self.assertEqual((p.tier, p.rust), ("full", True))
                self.assertEqual(p.affected, ci_fast_scope.EVERYTHING)

    # -- tier -----------------------------------------------------------------
    def test_an_ordinary_crate_change_takes_the_quick_tier_and_its_own_crate(self):
        self.make_merge("crates/engine/src/lib.rs")
        p = self.plan()
        self.assertEqual((p.tier, p.rust), ("quick", True))
        self.assertEqual(p.changed, ["engine"])
        self.assertEqual(p.affected, ["engine", "server"])
        self.assertEqual(p.scope, ["engine"])  # quick tests the DIRECTLY changed crates

    def test_every_audited_full_tier_path_takes_the_full_tier(self):
        """A `_FULL_TIER` entry that matched nothing would silently narrow the check."""
        samples = {
            "crates/sparq-core/src/store.rs", "crates/sparq-substrate/src/join.rs",
            "crates/sparq-lws-authn/src/lib.rs", "crates/sparq-lws-authn-saml/src/lib.rs",
            "crates/sparq-lws-crypt/src/lib.rs", "crates/sparq-lws-blob-fs/src/lib.rs",
            "crates/sparq-e2ee-ng/src/lib.rs",
            "crates/sparq-policy/src/lib.rs", "crates/sparq-trust/src/lib.rs",
            "crates/sparq-wac-oracle/src/lib.rs", "crates/sparq-secprop-vocab/src/lib.rs",
            "crates/sparq-lws-core/src/auth.rs", "crates/sparq-lws-core/src/store/blob.rs",
            "crates/sparq-lws-core/src/redis_replay.rs",
            "crates/sparq-lws-core/src/lws/mod.rs",
            "crates/sparq-solid/src/loader.rs", "crates/sparq-solid/src/materialize.rs",
            "crates/sparq-solid/src/rewrite.rs", "crates/sparq-solid/rules/acp-a.n3",
            "crates/sparq-server/src/http.rs",
            "crates/sparq-zk/src/lib.rs", "crates/sparq-zk-compose/src/lib.rs",
            "crates/sparq-zkrdf/src/lib.rs", "crates/sparq-merkle-suite/src/lib.rs",
            "crates/sparq-vc/src/lib.rs", "crates/sparq-canon/src/lib.rs",
            "crates/sparq-query-protocol/src/lib.rs", "crates/sparq-mpc/src/lib.rs",
            "crates/sparq-hdt/src/lib.rs", "crates/sparq-parse/src/lib.rs",
            "crates/sparq-jsonld/src/lib.rs", "crates/sparq-shaclc/src/lib.rs",
            "crates/sparq-terse/src/lib.rs", "crates/sparq-http3/src/lib.rs",
            "crates/sparq-fedclient/src/lib.rs", "crates/sparq-serve/src/lib.rs",
            "crates/sparq-mcp/src/lib.rs",
            "zk/sparql-evaluator/host/src/lib.rs", "vendor/spargebra/src/lib.rs",
            "Cargo.toml", "crates/sparq-geo/Cargo.toml", "Cargo.lock",
            "rust-toolchain", "rust-toolchain.toml", ".cargo/config.toml",
            ".github/workflows/ci-fast.yml", ".github/workflows/ci-main.yml",
            "scripts/ci_fast_scope.py",
            "scripts/ci_select.py", "scripts/ci_exact_evaluator_paths.py",
            "scripts/ci_audit_inputs.py", "scripts/unsafe-gate.py",
            "scripts/fetch-conformance.sh", "scripts/ci-free-disk.sh",
            "scripts/lib/fetch-retry.sh", "scripts/ci_exact_evaluator_evidence.py",
            "scripts/tests/test_ci_exact_evaluator_paths.py",
            "scripts/tests/_workflow_trigger_paths.py",
            ".github/actions/zk-exact-setup/action.yml",
            "ci/path-ownership.toml", ".config/nextest.toml",
        }
        for path in sorted(samples):
            with self.subTest(path):
                self.assertIsNotNone(ci_fast_scope.full_tier_match(path))
        # Every entry of the list must be exercised by one of those samples, so a new
        # surface cannot be added here without a case that proves it matches.
        matched = {ci_fast_scope.full_tier_match(path) for path in samples}
        reasons = {reason for _, reason in ci_fast_scope._FULL_TIER if reason is not None}
        self.assertEqual(reasons - matched, set())

    def test_no_module_of_the_fail_closed_crates_is_exempt(self):
        """M2, fail closed. sparq-solid, sparq-lws-core and sparq-server are listed whole.
        An exemption would need a module SHOWN to have no access-control, crypto, session,
        storage or network role — and the scan below finds no such module in any of them,
        so the allowlist is empty. If one is ever added while this still finds nothing
        clean, that is an exemption with no proof behind it and this test says so."""
        risky = re.compile(
            r"auth|acl|wac|token|credential|secret|\bkey\b|crypt|cipher|sign|session|cookie"
            r"|tls|cert|listen|socket|tcp|http|request|header|fs::|File::|read_to_string"
            r"|std::env|Command|store|blob|snapshot|backup|perm|open\(|write\(|Path",
            re.I)
        scanned = clean = 0
        for crate in ("sparq-solid", "sparq-lws-core", "sparq-server"):
            for path in sorted((ci_fast_scope.ROOT / "crates" / crate / "src").rglob("*.rs")):
                rel = str(path.relative_to(ci_fast_scope.ROOT))
                scanned += 1
                with self.subTest(rel):
                    self.assertIsNotNone(ci_fast_scope.full_tier_match(rel),
                                         "exempted from the audited full-tier list")
                if not risky.search(path.read_text(errors="replace")):
                    clean += 1
        self.assertGreater(scanned, 100, "the scan found almost no files — is the tree there?")
        self.assertEqual(clean, 0,
                         "a module of these crates now names none of those surfaces; it may "
                         "be a candidate for an exemption, with that scan as its proof")

    def test_an_ordinary_crate_path_is_not_on_the_full_tier_list(self):
        """The list must not be so wide that every diff is a full run."""
        for path in ("crates/sparq-geo/src/lib.rs", "crates/sparq-engine/src/exec.rs",
                     "crates/sparq-bench/src/lib.rs", "crates/sparq-cli/src/main.rs",
                     "crates/sparq-reason/src/lib.rs", "crates/sparq-kb/src/lib.rs",
                     "docs/x.md", "README.md"):
            with self.subTest(path):
                self.assertIsNone(ci_fast_scope.full_tier_match(path))

    def test_a_full_tier_path_forces_the_full_tier_through_the_plan(self):
        self.make_merge("crates/engine/src/lib.rs", "crates/core/src/store.rs")
        with patch.object(ci_fast_scope, "_FULL_TIER", [("crates/core/**", "the substrate")]):
            p = self.plan()
        self.assertEqual(p.tier, "full")
        self.assertIn("the substrate", p.reason)
        self.assertEqual(p.scope, ["core", "engine", "server"])  # full tests the CLOSURE

    # -- the fallbacks, through the real step conditions -----------------------
    def _fallbacks(self) -> dict[str, ci_fast_scope.Plan]:
        """Every way the planner can decide it cannot trust its own narrowing."""
        out = {}
        self.make_merge("crates/leaf/src/lib.rs")
        out["a stacked pull request"] = self.plan(base="claude/parent")
        out["an unknown checkout"] = self.plan(sha="0" * 40)
        with patch.object(ci_select, "load_metadata", side_effect=ci_select.SelectorError("x")):
            out["a metadata failure"] = self.plan()
        with patch.object(ci_select, "select", side_effect=RuntimeError("boom")):
            out["an unexpected error"] = self.plan()
        out["the merge queue"] = self.plan("merge_group")
        self.setUp()
        self.make_merge()
        out["an empty diff"] = self.plan()
        for label, path in (("a crate manifest", "crates/leaf/Cargo.toml"),
                            ("a vendored crate", "vendor/shim/src/lib.rs"),
                            ("a shadowed stdlib module", "scripts/fnmatch.py")):
            self.setUp()
            self.make_merge("crates/leaf/src/lib.rs", path)
            out[label] = self.plan()
        return out

    def test_every_fallback_takes_the_everything_set(self):
        """It needs no metadata: a fallback is exactly the case where the graph cannot be
        trusted, so narrowing through the graph is what must not happen."""
        for label, p in self._fallbacks().items():
            with self.subTest(label):
                self.assertEqual(p.tier, "full")
                self.assertEqual(p.affected, ci_fast_scope.EVERYTHING)
                self.assertEqual(p.changed, sorted(ci_fast_scope.NEXTEST_TODAY))
                self.assertTrue(p.reason.strip(), "a fallback must say why")

    def test_no_fallback_can_report_green_with_nothing_run(self):
        """THE BLOCKER THIS FILE EXISTS FOR. `tier == "full"` with an empty package set
        turns every step off, and a job whose steps all skip is GREEN. So each fallback
        is pushed through the real conditions of the real workflow file."""
        for label, p in self._fallbacks().items():
            with self.subTest(label):
                ran = steps_that_run(ci_fast_scope.outputs(p))
                for step in REAL_WORK:
                    self.assertIn(step, ran, f"{label} would report green without {step}")
                self.assertIn("Run conformance suite", ran)
                self.assertIn("Install cargo-nextest", ran)

    def test_the_full_tier_cannot_be_constructed_with_nothing_to_run(self):
        """Belt to the braces above: the outputs refuse to be written at all."""
        empty = ci_fast_scope.Plan("full", True, "a bug", [], [])
        with self.assertRaises(ci_select.SelectorError):
            ci_fast_scope.outputs(empty)

    # -- no Rust effect --------------------------------------------------------
    def test_a_diff_with_no_rust_effect_needs_no_cargo_at_all(self):
        """Requirement: no toolchain, no cache restore, no cargo. `cargo metadata` would
        be all three, so the decision must be reached before `select()` is called."""
        self.make_merge("notes/a.md")
        with patch.object(ci_select, "load_metadata",
                          side_effect=AssertionError("cargo metadata was called")):
            p = self.plan()
        self.assertEqual((p.tier, p.rust), ("none", False))
        ran = steps_that_run(ci_fast_scope.outputs(p))
        self.assertNotIn("Rust (pinned by rust-toolchain.toml)", ran)
        for step in REAL_WORK:
            self.assertNotIn(step, ran)

    def test_an_unrelated_crate_still_counts_as_a_rust_change(self):
        self.make_merge("crates/leaf/src/lib.rs", "notes/a.md")
        p = self.plan()
        self.assertEqual((p.tier, p.rust), ("quick", True))
        self.assertEqual(p.changed, ["leaf"])

    # -- CI-only paths ---------------------------------------------------------
    def test_a_workflow_or_script_only_diff_needs_no_cargo_either(self):
        """The commonest no-Rust change after prose: nothing here is read by this job
        (its own list names what is) or by any crate (the input audit enforces that)."""
        self.make_merge(".github/workflows/pages.yml", ".github/dependabot.yml",
                        "scripts/release-notes.py", "deny.toml",
                        "supply-chain/audits.toml")
        with patch.object(ci_select, "load_metadata",
                          side_effect=AssertionError("cargo metadata was called")):
            p = self.plan()
        self.assertEqual((p.tier, p.rust), ("none", False))

    def test_a_ci_only_path_does_not_widen_a_diff_that_changed_one_crate(self):
        self.make_merge("crates/engine/src/lib.rs", ".github/workflows/pages.yml",
                        "scripts/release-notes.py")
        p = self.plan()
        self.assertEqual((p.tier, p.changed), ("quick", ["engine"]))

    def test_a_ci_path_the_gate_itself_runs_is_never_inert(self):
        for path in (".github/workflows/ci-fast.yml", ".github/workflows/ci-main.yml",
                     "scripts/ci_select.py",
                     "scripts/fetch-conformance.sh", "scripts/ci-free-disk.sh",
                     ".github/actions/zk-exact-setup/action.yml",
                     "scripts/tests/test_ci_exact_evaluator_paths.py"):
            with self.subTest(path):
                self.assertFalse(ci_fast_scope.ci_only_inert(path, []))

    def test_a_ci_path_the_evaluator_leg_reacts_to_is_never_inert(self):
        """Those steps run unconditionally in the one job, so such a path still sets up
        toolchains and builds — calling it inert would contradict `rust=false`."""
        import ci_exact_evaluator_paths as ep
        files = [p for p in sorted(ep.EXACT_FILES)
                 if ci_fast_scope._under_ci_only_root(p)]
        prefixes = [p for p in sorted(ep.EXACT_PREFIXES)
                    if ci_fast_scope._under_ci_only_root(p)]
        self.assertTrue(files and prefixes)
        for path in files + [f"{p}x.yml" for p in prefixes]:
            with self.subTest(path):
                self.assertFalse(ci_fast_scope.ci_only_inert(path, []))

    def test_a_ci_path_a_crate_reads_is_never_inert(self):
        """The audit forces the attribution; this is the half that honours it. Without
        it the reading crate's tests would be skipped by the one required check."""
        attributed = [{"pattern": ".github/workflows/differential.yml",
                       "crates": ["sparq-bench"]}]
        reader = [{"pattern": "scripts/shard.py", "readers": ["sparq-bench"]}]
        self.assertFalse(ci_fast_scope.ci_only_inert(
            ".github/workflows/differential.yml", attributed))
        self.assertFalse(ci_fast_scope.ci_only_inert("scripts/shard.py", reader))
        # ...and the same path with nothing declared about it is inert.
        self.assertTrue(ci_fast_scope.ci_only_inert(".github/workflows/differential.yml", []))

    def test_the_real_ownership_map_keeps_every_declared_ci_read_out_of_the_inert_set(self):
        """Against the real repo: the audit's findings and this file's inert set are two
        views of one declaration, so every attributed CI path must fail `ci_only_inert`."""
        entries = ci_select.load_ownership_map(
            str(ci_fast_scope.ROOT / "ci/path-ownership.toml"))
        declared = [e["pattern"] for e in entries
                    if (e.get("crates") or e.get("readers"))
                    and ci_fast_scope._under_ci_only_root(e["pattern"])]
        self.assertTrue(declared, "no CI path is attributed to a crate; the audit says one is")
        for pattern in declared:
            with self.subTest(pattern):
                self.assertFalse(ci_fast_scope.ci_only_inert(pattern, entries))

    def test_a_script_named_like_a_stdlib_module_runs_everything(self):
        """A `scripts/<stdlib name>.py` added by the diff would be imported INSTEAD of the
        standard library by anything the gate runs from that directory."""
        for name in ("fnmatch", "json", "re"):
            with self.subTest(name):
                self.assertEqual(ci_fast_scope._shadows_stdlib([f"scripts/{name}.py"]),
                                 f"scripts/{name}.py")
        self.assertIsNone(ci_fast_scope._shadows_stdlib(
            ["scripts/ci_select.py", "scripts/fnmatch.sh", "notes/json.py"]))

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

    def test_the_full_tier_builds_the_whole_core_package_set_and_narrows_with_a_filter(self):
        plan = ci_fast_scope.Plan("full", True, "",
                                  changed=["sparq-core"],
                                  affected=["sparq-core", "sparq-engine", "sparq-geo"])
        values = ci_fast_scope.outputs(plan)
        packages = values["packages"].split()
        clippy = values["clippy"].split()
        for crate in ci_fast_scope.CORE_CRATES:
            self.assertIn(crate, packages, "a smaller package set resolves other features")
            self.assertIn(crate, clippy, "clippy unifies features over its package set too")
        self.assertEqual(values["filterset"],
                         "(package(=sparq-core) + package(=sparq-engine)) and "
                         f"not ({ci_fast_scope.slow_filterset()})")
        self.assertEqual(values["profile"], "ci")

    def test_the_filterset_never_names_a_package_the_command_line_leaves_out(self):
        """nextest resolves `package(=X)` against the packages the run actually built; a
        filterset naming one the `-p` list omits is an error, not an empty set."""
        for tier in ("quick", "full"):
            for plan in (ci_fast_scope.Plan(tier, True, "", ["sparq-geo"], ["sparq-geo", "sparq-cli"]),
                         ci_fast_scope.everything("why")):
                values = ci_fast_scope.outputs(plan)
                with self.subTest(tier=tier, reason=plan.reason):
                    named = set(re.findall(r"package\(=([\w-]+)\)", values["filterset"]))
                    built = set(values["packages"].split()) - {"-p"}
                    self.assertTrue(named)
                    self.assertEqual(named - built, set())

    def test_the_quick_tier_tests_and_lints_the_directly_changed_crate(self):
        plan = ci_fast_scope.Plan("quick", True, "",
                                  changed=["sparq-geo"], affected=["sparq-geo", "sparq-cli"])
        values = ci_fast_scope.outputs(plan)
        self.assertEqual(values["packages"], "-p sparq-geo")
        self.assertEqual(values["filterset"], "package(=sparq-geo)")
        # clippy still covers the affected crates among this check's own set.
        self.assertEqual(values["clippy"].split(), ["-p", "sparq-cli", "-p", "sparq-geo"])
        self.assertEqual(values["durable"], "false")

    def test_a_package_with_no_library_is_left_out_of_the_doctest_step(self):
        """`cargo test -p <bin-only crate> --doc` exits 101 "no library targets found".
        It is survivable on main only because the command names other packages too."""
        plan = ci_fast_scope.Plan("quick", True, "", ["sparq-cli"], ["sparq-cli"])
        values = ci_fast_scope.outputs(plan)
        self.assertEqual(values["doc_packages"], "")
        self.assertNotIn("Doctests (nextest does not run these)", steps_that_run(values))
        mixed = ci_fast_scope.outputs(
            ci_fast_scope.Plan("quick", True, "", ["sparq-cli", "sparq-geo"],
                               ["sparq-cli", "sparq-geo"]))
        self.assertEqual(mixed["doc_packages"], "-p sparq-geo")

    def test_the_everything_set_is_every_crate_this_job_can_test(self):
        self.assertEqual(ci_fast_scope.EVERYTHING,
                         sorted({*ci_fast_scope.NEXTEST_TODAY, *ci_fast_scope.DEDICATED,
                                 "sparq-conformance"}))
        values = ci_fast_scope.outputs(ci_fast_scope.everything("why"))
        for key in ("clippy_any", "tests_any", "durable", "merkle", "zkrdf", "conformance",
                    "lws_saml", "lws_saml_tests", "guards", "audit", "unsafe_register"):
            with self.subTest(key):
                self.assertEqual(values[key], "true")

    def test_the_ratchet_keys_on_the_closure_in_both_tiers(self):
        """An engine change is a quick tier but must still run the W3C ratchet."""
        for tier in ("quick", "full"):
            with self.subTest(tier):
                plan = ci_fast_scope.Plan(tier, True, "", changed=["sparq-engine"],
                                          affected=["sparq-engine", "sparq-conformance"])
                self.assertEqual(ci_fast_scope.outputs(plan)["conformance"], "true")

    def test_the_guards_run_on_their_own_inputs_and_on_every_full_tier(self):
        """m3: the selection's own tests only ran in a non-blocking lane. They cost the
        gate nothing on a docs-only diff, which is why they key on the inputs."""
        docs = ci_fast_scope.Plan("none", False, "prose", paths=["docs/x.md"])
        self.assertEqual(ci_fast_scope.outputs(docs)["guards"], "false")
        for path in ("scripts/tests/test_ci_fast_scope.py",
                     "scripts/check-nextest-slow-list.py",
                     ".github/workflows/ci-main.yml"):
            with self.subTest(path):
                touched = ci_fast_scope.Plan("quick", True, "", ["sparq-geo"], ["sparq-geo"],
                                             paths=[path])
                self.assertEqual(ci_fast_scope.outputs(touched)["guards"], "true")
        full = ci_fast_scope.Plan("full", True, "", ["sparq-core"], ["sparq-core"],
                                  paths=["crates/sparq-core/src/lib.rs"])
        self.assertEqual(ci_fast_scope.outputs(full)["guards"], "true")

    def test_a_diff_in_the_selection_machinery_takes_the_full_tier_and_its_guards(self):
        """A change to the selection's own tests is not a cheap diff: `ci_select`'s
        trigger table treats every `scripts/**` path as a full run, and the gate does not
        narrow that. So the guards run, and so does everything else — which is the right
        answer for a pull request that edits the thing doing the deciding."""
        self.make_merge("scripts/tests/test_ci_fast_scope.py")
        p = self.plan()
        self.assertEqual((p.tier, p.rust), ("full", True))
        values = ci_fast_scope.outputs(p)
        self.assertEqual(values["guards"], "true")
        ran = steps_that_run(values)
        self.assertIn("The selection's own guards", ran)
        for step in REAL_WORK:
            self.assertIn(step, ran)

    def test_the_audit_never_runs_on_a_diff_that_promises_no_cargo(self):
        """`cargo metadata` under a pinned rust-toolchain.toml is itself a toolchain
        install, so the input audit may not run in the `none` tier. It keys on `rust`
        alone: everything it reads is a Rust path or on the full-tier list, both of which
        make `rust` true, so nothing it covers slips past."""
        self.make_merge("notes/a.md")
        with patch.object(ci_select, "load_metadata",
                          side_effect=AssertionError("cargo metadata was called")):
            values = ci_fast_scope.outputs(self.plan())
        self.assertEqual((values["rust"], values["audit"]), ("false", "false"))
        self.assertEqual(ci_fast_scope.outputs(ci_fast_scope.everything("why"))["audit"],
                         "true")

    def test_the_slow_list_is_read_from_the_nextest_config(self):
        entries = ci_fast_scope.slow_tests()
        self.assertTrue(entries)
        for entry in entries:
            with self.subTest(entry["filter"]):
                self.assertTrue(entry["reason"].strip())
                self.assertTrue(entry["main_step"].strip())
                self.assertRegex(entry["filter"],
                                 r"^package\(=[\w-]+\) & binary\(=[\w-]+\)$")
        self.assertEqual(ci_fast_scope.slow_filterset(),
                         " + ".join(e["filter"] for e in entries))

    # -- the local entry point -------------------------------------------------
    def test_the_planner_prints_what_to_run_locally(self):
        """`--base origin/main` is how an author gets the same answer the gate gets."""
        # Where an author actually stands: on their branch, before any merge.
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
            code = ci_fast_scope.main(["--base", "main", "--repo-root", str(self.root)])
        text = buf.getvalue()
        self.assertEqual(code, 0)
        self.assertIn("tier=quick", text)
        self.assertIn("cargo clippy", text)
        self.assertNotIn("GITHUB_OUTPUT", text)


class WorkspaceFacts(unittest.TestCase):
    """Constants pinned against the real workspace, not the toy graph."""

    def test_the_packages_with_no_library_are_the_real_ones(self):
        """`cargo test -p <crate> --doc` exits 101 for a package with no library target.
        Read off the TREE, not from `cargo metadata`: the guards that run this file can
        fire on a diff whose tier is `none`, which promises no cargo at all."""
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


class ConditionReader(unittest.TestCase):
    """The reader the tests above lean on must not pass what it cannot read."""

    VALUES = {"tier": "full", "rust": "true", "doc_packages": "-p x"}

    def test_it_reads_the_forms_the_workflow_uses(self):
        self.assertTrue(would_run({"if": "steps.plan.outputs.rust == 'true'"}, self.VALUES))
        self.assertFalse(would_run({"if": "steps.plan.outputs.tier == 'quick'"}, self.VALUES))
        self.assertTrue(would_run({"if": "steps.plan.outputs.doc_packages != ''"}, self.VALUES))
        self.assertTrue(would_run(
            {"if": "steps.plan.outputs.rust == 'true' && !cancelled()"}, self.VALUES))
        self.assertTrue(would_run({}, self.VALUES))

    def test_it_raises_on_anything_else(self):
        for condition in ("github.event_name == 'push'", "success()",
                          "steps.other.outputs.x == 'true'"):
            with self.subTest(condition), self.assertRaises(AssertionError):
                would_run({"if": condition}, self.VALUES)

    def test_an_unset_output_is_a_missing_key_not_a_silent_false(self):
        with self.assertRaises(KeyError):
            would_run({"if": "steps.plan.outputs.absent == 'true'"}, self.VALUES)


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

    def test_no_step_of_the_required_job_waits_on_another_job(self):
        self.assertNotIn("needs.", self.text)
        self.assertNotIn("github.event_name", self.text)

    def test_only_a_pull_request_and_the_merge_queue_reach_the_required_check(self):
        trigger = self.workflow.get("on", self.workflow.get(True))
        self.assertEqual(sorted(trigger), ["merge_group", "pull_request"])
        self.assertEqual(trigger["pull_request"]["types"],
                         ["opened", "synchronize", "reopened"])

    def test_main_runs_the_same_suite_in_a_file_of_its_own(self):
        trigger = self.main.get("on", self.main.get(True))
        self.assertEqual(sorted(trigger), ["push", "workflow_dispatch"])
        self.assertEqual(trigger["push"]["branches"], ["main"])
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
                            or "install-action" in body or "zk-exact-setup" in body)
            if not touches_rust:
                continue
            with self.subTest(step=name):
                self.assertTrue(seen_plan, "runs cargo before the plan step")
                self.assertNotEqual(str(step.get("if", "")), "",
                                    "every cargo step must be gated on the plan")

    def test_a_diff_with_no_rust_effect_runs_only_cheap_steps(self):
        """Requirement 5, read off the file: what is left for a prose diff must be the
        checkout, the plan and the python classification steps — no cargo, no cache."""
        values = ci_fast_scope.outputs(
            ci_fast_scope.Plan("none", False, "prose", paths=["docs/x.md"]))
        for step in self.gate["steps"]:
            if not would_run(step, values):
                continue
            body = str(step.get("run", "")) + str(step.get("uses", ""))
            with self.subTest(step=step.get("name") or step.get("uses")):
                for expensive in ("cargo ", "rust-cache", "install-action", "zk-exact-setup"):
                    self.assertNotIn(expensive, body)

    def test_the_plan_runs_the_selector_from_the_base_commit_in_isolated_mode(self):
        """P1/P2: the planner that decides what to run must not be the pull request's own
        copy, and nothing in the working tree may be on its import path."""
        plan = next(s for s in self.gate["steps"] if s.get("id") == "plan")
        run = plan["run"]
        self.assertIn("git archive", run)
        self.assertIn("HEAD^1", run)
        self.assertIn("python3 -I", run)
        self.assertIn("--everything", run, "no base copy must fall back to the whole set")
        checkout = next(s for s in self.gate["steps"] if "actions/checkout" in str(s.get("uses")))
        self.assertGreaterEqual(int(checkout["with"]["fetch-depth"]), 2)

    def _run_plan_step(self, base_planner: str | None) -> tuple[int, dict[str, str]]:
        """Execute the real plan step on a two-parent merge whose base has `base_planner`."""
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

    def test_a_base_selector_that_misses_an_output_runs_everything(self):
        """An unset output skips its step. A base copy from before an output existed, a
        broken one and a missing one must each run the whole set, not nothing."""
        speaks_old = ("import os\n"
                      "open(os.environ['GITHUB_OUTPUT'], 'a').write('affected=x\\nany=true\\n')\n")
        for label, planner in (("older outputs", speaks_old), ("crash", "raise SystemExit(3)\n"),
                               ("missing", None)):
            with self.subTest(base=label):
                code, values = self._run_plan_step(planner)
                self.assertEqual(code, 0)
                self.assertEqual(values.get("tier"), "full")
                self.assertNotIn("any", values, "nothing of the refused plan may leak through")
                ran = {s.get("name") for s in self.gate["steps"] if would_run(s, values)}
                for name in REAL_WORK:
                    self.assertIn(name, ran)

    def test_a_base_selector_with_every_output_decides(self):
        """The control: the base copy is used when it speaks this workflow's language."""
        source = (ci_fast_scope.ROOT / "scripts/ci_fast_scope.py").read_text()
        marked = source.replace('"tier": ', '"from_base": "yes", "tier": ', 1)
        self.assertNotEqual(source, marked)
        code, values = self._run_plan_step(marked)
        self.assertEqual(code, 0)
        self.assertEqual(values.get("from_base"), "yes")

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

    def test_no_script_this_job_runs_can_be_treated_as_having_no_rust_effect(self):
        """DERIVED FROM THE WORKFLOW, so the audited declarations cannot fall behind it: a
        step that starts running a new script makes this red until one of the three proofs
        covers it — the full-tier list, the evaluator leg's own selector, the guards'
        inputs, or an ownership-map attribution. Otherwise a diff confined to that script
        would be waved through as having no Rust effect by the script it changed."""
        referenced: set[str] = set()
        for step in self.gate["steps"]:
            uses = str(step.get("uses", ""))
            if uses.startswith("./"):
                # The action's own definition, which the closure below then scans like a
                # script, so a step the action runs is covered too.
                referenced.update(f"{uses[2:]}/action.{suffix}" for suffix in ("yml", "yaml")
                                  if (ci_fast_scope.ROOT / f"{uses[2:]}/action.{suffix}").is_file())
            run = str(step.get("run", ""))
            # `-m unittest discover -s scripts/tests -p 'x.py'` names one file, not a dir.
            for directory, pattern in re.findall(r"-s\s+(scripts/\S+)\s+-p\s+'([^']+)'", run):
                referenced.add(f"{directory}/{pattern}")
                run = run.replace(directory, "")
            # `-m unittest scripts.tests.x` names a module by its import path.
            for module in re.findall(r"\bscripts\.tests\.(\w+)", run):
                referenced.add(f"scripts/tests/{module}.py")
            referenced.update(re.findall(r"\bscripts/[\w./-]*\w", run))
        # ...and whatever those scripts SOURCE, CALL or IMPORT (a mention in a comment or
        # in a path list is not a gate input, so the patterns are the call forms only).
        pending, seen = sorted(referenced), set()
        while pending:
            script = pending.pop()
            if script in seen:
                continue
            seen.add(script)
            path = ci_fast_scope.ROOT / script
            if not path.is_file():
                continue
            body = path.read_text(encoding="utf-8", errors="replace")
            found = {m for groups in re.findall(
                r"""(?x)
                    (?:^|\s)(?:source|\.)\s+"?[^"\s]*?(scripts/[\w./-]+)
                  | (?:python3?|bash|sh)\s+"?(scripts/[\w./-]+)
                  | (?:^|\s)\./(scripts/[\w./-]+)""", body, re.MULTILINE)
                for m in groups if m}
            for name in re.findall(r"^\s*(?:import|from) (\w+)", body, re.MULTILINE):
                for candidate in (path.parent / f"{name}.py",
                                  ci_fast_scope.ROOT / f"scripts/{name}.py"):
                    if candidate.is_file():
                        found.add(str(candidate.relative_to(ci_fast_scope.ROOT)))
            referenced |= found
            pending.extend(sorted(found - seen))
        # A path the workflow names but that is not on disk is a broken step, not a
        # selection question, so only real files are asserted on here.
        referenced = {p for p in referenced if (ci_fast_scope.ROOT / p).is_file()}
        self.assertIn("scripts/ci_fast_scope.py", referenced)  # the derivation found work
        self.assertIn("scripts/lib/fetch-retry.sh", referenced)  # ...transitively, too
        self.assertIn("scripts/check-nextest-slow-list.py", referenced)  # ...and the guards
        self.assertTrue(any(p.startswith(".github/actions/") for p in referenced))
        entries = ci_select.load_ownership_map(
            str(ci_fast_scope.ROOT / "ci/path-ownership.toml"))
        for path in sorted(referenced):
            with self.subTest(path):
                self.assertFalse(
                    ci_fast_scope.ci_only_inert(path, entries),
                    f"{path} is run by the required job, but a diff confined to it would "
                    "be treated as having no Rust effect")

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

    def test_the_saml_test_leg_is_full_tier_only(self):
        """It recompiles sparq-lws-core under a second feature set and repeats its whole
        suite; every path the SAML suite is about is on the full-tier list already."""
        step = next(s for s in self.gate["steps"]
                    if s.get("name") == "Tests (LWS server with the SAML suite)")
        self.assertEqual(step["if"], "steps.plan.outputs.lws_saml_tests == 'true'")
        quick = ci_fast_scope.outputs(
            ci_fast_scope.Plan("quick", True, "", ["sparq-lws-core"], ["sparq-lws-core"]))
        full = ci_fast_scope.outputs(
            ci_fast_scope.Plan("full", True, "", ["sparq-lws-core"], ["sparq-lws-core"]))
        self.assertEqual((quick["lws_saml_tests"], full["lws_saml_tests"]), ("false", "true"))
        # ...but its clippy stays on both: one crate under one feature set, kept warm.
        self.assertEqual((quick["lws_saml"], full["lws_saml"]), ("true", "true"))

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
        self.assertEqual(step["env"], {"FILTERSET": "${{ steps.plan.outputs.filterset }}"})
        self.assertIn('-E "$FILTERSET"', step["run"])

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

    def test_the_saml_leg_excludes_the_slow_list_from_the_same_one_table(self):
        """It has no filterset of its own, and under `--profile ci` nothing else would
        keep the real-process binaries out of a multi-threaded nextest run."""
        step = next(s for s in self.gate["steps"]
                    if s.get("name") == "Tests (LWS server with the SAML suite)")
        self.assertEqual(step["env"], {"SLOW": "${{ steps.plan.outputs.slow }}"})
        self.assertIn('-E "not ($SLOW)"', step["run"])
        self.assertEqual(
            ci_fast_scope.outputs(ci_fast_scope.everything("why"))["slow"],
            ci_fast_scope.slow_filterset())

    def test_the_full_differential_grid_runs_after_the_merge_and_not_before(self):
        """The engine's id-fold differential walks every PAIR of its three axes by
        default and the three-way corners only when this is set. The required check's
        budget is the reason it is unset there; every run after a merge sets it, or the
        corners would run nowhere."""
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
