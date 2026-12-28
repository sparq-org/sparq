#!/usr/bin/env python3
"""ci-fast is ONE job on a pull request, and it may narrow only what it can prove.

`ci_select.py`'s own suite covers the selection math. This one covers
`ci_fast_scope.py` — the role / Rust / tier decision and the step outputs — and how
`.github/workflows/ci-fast.yml` wires them.
"""

import contextlib
import io
import os
import re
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
WORKFLOW = ci_fast_scope.ROOT / ".github/workflows/ci-fast.yml"
#: Every job that exists only for main / merge_group / dispatch.
MAIN_ONLY = ["lint", "test", "test-zkrdf", "test-reason", "conformance",
             "evaluator-docs", "test-backing"]
EVENT_CONDITION = "github.event_name != 'pull_request'"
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


class Plan(unittest.TestCase):
    """The role / Rust / tier decision, over a real two-parent test merge."""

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

    # -- role -----------------------------------------------------------------
    def test_a_pull_request_is_the_gate_and_every_other_event_only_aggregates(self):
        self.make_merge("crates/engine/src/lib.rs")
        self.assertEqual(self.plan().role, "gate")
        for event in ("push", "merge_group", "workflow_dispatch", ""):
            with self.subTest(event):
                p = self.plan(event)
                self.assertEqual((p.role, p.tier, p.rust), ("aggregate", "none", False))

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
            "crates/sparq-lws-authn-openid/src/lib.rs", "crates/sparq-lws-authn-ssi/src/lib.rs",
            "crates/sparq-policy/src/lib.rs", "crates/sparq-trust/src/lib.rs",
            "crates/sparq-wac-oracle/src/lib.rs",
            "crates/sparq-lws-core/src/auth.rs", "crates/sparq-lws-core/src/auth_cache.rs",
            "crates/sparq-lws-core/src/auth_wasm.rs", "crates/sparq-lws-core/src/acl_cache.rs",
            "crates/sparq-lws-core/src/authz/wac.rs", "crates/sparq-lws-core/src/identity.rs",
            "crates/sparq-lws-core/src/pop/cert_bound.rs",
            "crates/sparq-lws-core/src/lws/access.rs",
            "crates/sparq-lws-core/src/lws/authz_server.rs",
            "crates/sparq-lws-core/src/lws/tokens.rs",
            "crates/sparq-lws-core/src/ldp/public_read_skip.rs",
            "crates/sparq-solid/src/authindex.rs", "crates/sparq-solid/src/credentials.rs",
            "crates/sparq-solid/src/decide.rs", "crates/sparq-solid/src/odrl_bridge.rs",
            "crates/sparq-solid/src/odrl_enforce.rs", "crates/sparq-solid/src/pattern_scope.rs",
            "crates/sparq-solid/src/trust_wire.rs", "crates/sparq-solid/src/wac_conformance.rs",
            "crates/sparq-server/src/access_audit.rs", "crates/sparq-server/src/solid_authz.rs",
            "crates/sparq-server/src/cors_config.rs",
            "crates/sparq-zk/src/lib.rs", "crates/sparq-zk-compose/src/lib.rs",
            "crates/sparq-zkrdf/src/lib.rs", "crates/sparq-merkle-suite/src/lib.rs",
            "crates/sparq-vc/src/lib.rs", "crates/sparq-canon/src/lib.rs",
            "crates/sparq-query-protocol/src/lib.rs", "crates/sparq-mpc/src/lib.rs",
            "zk/sparql-evaluator/host/src/lib.rs", "vendor/spargebra/src/lib.rs",
            "Cargo.toml", "crates/sparq-geo/Cargo.toml", "Cargo.lock",
            "rust-toolchain", "rust-toolchain.toml", ".cargo/config.toml",
            ".github/workflows/ci-fast.yml", "scripts/ci_fast_scope.py",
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
        self.assertEqual({reason for _, reason in ci_fast_scope._FULL_TIER} - matched, set())

    def test_an_ordinary_crate_path_is_not_on_the_full_tier_list(self):
        """The list must not be so wide that every diff is a full run."""
        for path in ("crates/sparq-geo/src/lib.rs", "crates/sparq-engine/src/exec.rs",
                     "crates/sparq-lws-core/src/store/blob.rs",
                     "crates/sparq-solid/src/loader.rs", "crates/sparq-server/src/http.rs",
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

    def test_everything_runs_for_a_stacked_pull_request(self):
        """Its green check would survive on the commit after retargeting to main."""
        self.make_merge("crates/leaf/src/lib.rs")
        for base in ("claude/parent", ""):
            with self.subTest(base):
                self.assertEqual(self.plan(base=base).tier, "full")

    def test_shared_and_unowned_paths_run_everything(self):
        for path in ("Cargo.lock", "unowned/file",
                     "crates/leaf/Cargo.toml", "vendor/shim/src/lib.rs"):
            with self.subTest(path):
                self.setUp()
                self.make_merge("crates/leaf/src/lib.rs", path)
                self.assertEqual(self.plan().tier, "full")

    def test_an_empty_diff_runs_everything(self):
        self.make_merge()
        self.assertEqual(self.plan().tier, "full")

    def test_an_unexpected_checkout_or_error_runs_everything(self):
        self.make_merge("crates/leaf/src/lib.rs")
        self.assertEqual(self.plan(sha="0" * 40).tier, "full")
        with patch.object(ci_select, "load_metadata", side_effect=ci_select.SelectorError("x")):
            self.assertEqual(self.plan().tier, "full")
        self.git("checkout", "-q", "pr")
        self.assertEqual(self.plan().tier, "full")

    # -- no Rust effect --------------------------------------------------------
    def test_a_diff_with_no_rust_effect_needs_no_cargo_at_all(self):
        """Requirement: no toolchain, no cache restore, no cargo. `cargo metadata` would
        be all three, so the decision must be reached before `select()` is called."""
        self.make_merge("notes/a.md")
        with patch.object(ci_select, "load_metadata",
                          side_effect=AssertionError("cargo metadata was called")):
            p = self.plan()
        self.assertEqual((p.tier, p.rust, p.role), ("none", False, "gate"))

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
                        "scripts/release-notes.py", "scripts/tests/test_path_ownership.py",
                        "deny.toml", "supply-chain/audits.toml")
        with patch.object(ci_select, "load_metadata",
                          side_effect=AssertionError("cargo metadata was called")):
            p = self.plan()
        self.assertEqual((p.tier, p.rust, p.role), ("none", False, "gate"))

    def test_a_ci_only_path_does_not_widen_a_diff_that_changed_one_crate(self):
        self.make_merge("crates/engine/src/lib.rs", ".github/workflows/pages.yml",
                        "scripts/release-notes.py")
        p = self.plan()
        self.assertEqual((p.tier, p.changed), ("quick", ["engine"]))

    def test_a_ci_path_the_gate_itself_runs_is_never_inert(self):
        for path in (".github/workflows/ci-fast.yml", "scripts/ci_select.py",
                     "scripts/fetch-conformance.sh", "scripts/ci-free-disk.sh",
                     ".github/actions/zk-exact-setup/action.yml",
                     "scripts/tests/test_ci_exact_evaluator_paths.py"):
            with self.subTest(path):
                self.assertFalse(ci_fast_scope.ci_only_inert(path, []))

    def test_a_ci_path_the_evaluator_leg_reacts_to_is_never_inert(self):
        """Those steps are keyed on the role, not the tier, so such a path still sets up
        toolchains and builds — calling it inert would contradict `rust=false`."""
        import ci_exact_evaluator_paths as ep
        files = [p for p in sorted(set(ep.EXACT_FILES) | set(ep.PR_FILES))
                 if ci_fast_scope._under_ci_only_root(p)]
        prefixes = [p for p in sorted(set(ep.EXACT_PREFIXES) | set(ep.PR_PREFIXES))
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

    # -- outputs ---------------------------------------------------------------
    def test_outputs_are_written_for_every_gated_step(self):
        out = self.root / "output"
        out.write_text("")
        plan = ci_fast_scope.Plan("gate", "quick", True, "", ["leaf"], ["leaf"])
        with patch.dict(os.environ, {"GITHUB_OUTPUT": str(out)}), \
                patch.object(ci_fast_scope, "plan", return_value=plan), \
                contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(ci_fast_scope.main(), 0)
        written = dict(line.split("=", 1) for line in out.read_text().splitlines())
        self.assertEqual(written["role"], "gate")
        self.assertEqual(written["tier"], "quick")
        self.assertEqual(written["profile"], "quick")
        self.assertEqual(written["packages"], "-p leaf")
        self.assertEqual(written["filterset"], "package(=leaf)")
        self.assertEqual(written["tests_any"], "true")
        self.assertEqual(written["durable"], "false")

    def test_the_aggregate_role_asks_for_no_work_at_all(self):
        values = ci_fast_scope.outputs(ci_fast_scope.Plan("aggregate", "none", False, ""))
        self.assertEqual(values["role"], "aggregate")
        for key in ("clippy_any", "tests_any", "lws_saml", "durable", "merkle", "zkrdf",
                    "conformance", "rust"):
            with self.subTest(key):
                self.assertEqual(values[key], "false")

    def test_the_full_tier_builds_the_whole_core_package_set_and_narrows_with_a_filter(self):
        plan = ci_fast_scope.Plan("gate", "full", True, "",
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
                         "not (binary(durable_restart) + binary(backup_restore))")
        self.assertEqual(values["profile"], "ci")

    def test_the_quick_tier_tests_and_lints_the_directly_changed_crate(self):
        plan = ci_fast_scope.Plan("gate", "quick", True, "",
                                  changed=["sparq-geo"], affected=["sparq-geo", "sparq-cli"])
        values = ci_fast_scope.outputs(plan)
        self.assertEqual(values["packages"], "-p sparq-geo")
        self.assertEqual(values["filterset"], "package(=sparq-geo)")
        # clippy still covers the affected crates among this check's own set.
        self.assertEqual(values["clippy"].split(), ["-p", "sparq-cli", "-p", "sparq-geo"])
        self.assertEqual(values["durable"], "false")

    def test_the_ratchet_keys_on_the_closure_in_both_tiers(self):
        """An engine change is a quick tier but must still run the W3C ratchet."""
        for tier in ("quick", "full"):
            with self.subTest(tier):
                plan = ci_fast_scope.Plan("gate", tier, True, "", changed=["sparq-engine"],
                                          affected=["sparq-engine", "sparq-conformance"])
                self.assertEqual(ci_fast_scope.outputs(plan)["conformance"], "true")

    def test_the_slow_list_is_read_from_the_nextest_config(self):
        entries = ci_fast_scope.slow_tests()
        self.assertTrue(entries)
        for entry in entries:
            with self.subTest(entry["filter"]):
                self.assertTrue(entry["reason"].strip())
                self.assertTrue(entry["main_step"].strip())
        self.assertEqual(ci_fast_scope.slow_filterset(),
                         " + ".join(e["filter"] for e in entries))


class Wiring(unittest.TestCase):
    def setUp(self):
        self.text = WORKFLOW.read_text()
        self.workflow = yaml.safe_load(self.text)
        self.jobs = self.workflow["jobs"]
        self.gate = self.jobs["ci-fast"]

    def test_exactly_one_job_is_named_ci_fast_and_it_is_never_skipped(self):
        """A skipped job reads as SATISFIED to branch protection, and two jobs of this
        name on one commit would let one shadow the other."""
        named = [name for name, job in self.jobs.items() if job.get("name") == "ci-fast"]
        self.assertEqual(named, ["ci-fast"])
        self.assertEqual(self.gate["if"], "always()")
        # The only swallowed step anywhere here is the non-blocking formatter.
        swallowing = [s.get("name") for job in self.jobs.values() for s in job["steps"]
                      if s.get("continue-on-error")]
        self.assertEqual(set(swallowing),
                         {"rustfmt (non-blocking until the workspace reformat lands)"})

    def test_every_other_job_is_skipped_without_a_runner_on_a_pull_request(self):
        self.assertEqual(sorted(set(self.jobs) - {"ci-fast"}), sorted(MAIN_ONLY))
        for name in MAIN_ONLY:
            with self.subTest(name):
                self.assertEqual(self.jobs[name]["if"], EVENT_CONDITION)

    def test_the_verdict_requires_every_job_this_event_ran(self):
        """On main the required check is only as good as the jobs it waits for."""
        needs = self.gate["needs"]
        # The backing matrix has never been in the required set (it is documented as
        # main-only); everything else main runs must be.
        self.assertEqual(sorted(needs), sorted(set(MAIN_ONLY) - {"test-backing"}))
        script = next(s for s in self.gate["steps"]
                      if s.get("name") == "Verdict of the jobs this event ran")
        self.assertEqual(script["if"], "steps.plan.outputs.role == 'aggregate'")
        for status in ("failure", "cancelled", "skipped"):
            for job in needs:
                with self.subTest(job=job, status=status):
                    results = {n: {"result": status if n == job else "success"} for n in needs}
                    import json
                    result = subprocess.run(
                        ["bash", "-e", "-c", script["run"]], capture_output=True, text=True,
                        env=dict(os.environ, NEEDS=json.dumps(results)))
                    self.assertEqual(result.returncode, 1, result.stderr)
                    self.assertIn(f"{job}: {status}", result.stdout)

    def test_the_gate_and_the_aggregator_are_complementary_halves_of_one_job(self):
        """Every step either belongs to the pull-request gate or to main's verdict."""
        gate_steps = aggregate_steps = 0
        for step in self.gate["steps"]:
            condition = str(step.get("if", ""))
            if "role == 'aggregate'" in condition:
                aggregate_steps += 1
            elif ("steps.plan.outputs" in condition or "steps.docs.outputs" in condition
                  or "steps.unsafe.outputs" in condition
                  or condition == "github.event_name == 'pull_request'"):
                gate_steps += 1
            else:  # checkout and the plan step itself run for both
                with self.subTest(step=step.get("name") or step.get("uses")):
                    self.assertIn(step.get("id", ""), ("", "plan"))
        self.assertEqual(aggregate_steps, 1)
        self.assertGreater(gate_steps, 15)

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

    def test_the_gate_restores_a_cache_that_main_actually_saves(self):
        """rust-cache keys carry the JOB id, and on main this job runs no cargo — without
        a shared key nothing it restores could ever have been written."""
        gate_cache = next(s for s in self.gate["steps"] if "rust-cache" in str(s.get("uses", "")))
        key = gate_cache["with"]["shared-key"]
        savers = [name for name, job in self.jobs.items()
                  if any(s.get("with", {}).get("shared-key") == key
                         for s in job["steps"] if "rust-cache" in str(s.get("uses", "")))]
        self.assertEqual(sorted(savers), ["ci-fast", "test"])
        # …and that saver must build every leg the gate can run, or a pull request pays
        # for a cold build of whatever it did not.
        warm = next(s for s in self.jobs["test"]["steps"]
                    if str(s.get("name", "")).startswith("Warm the required job's cache"))
        for command in ("-p sparq-conformance", "-p sparq-zkrdf", "-p sparq-reason"):
            with self.subTest(command):
                self.assertIn(command, warm["run"])
        # clippy's workspace-member artefacts come from clippy-driver, so the test build
        # above leaves none behind: every clippy line the gate can run must be warmed by
        # the same command the `lint` job uses, or the fingerprints will not match.
        lint_clippy = [s["run"].strip() for s in self.jobs["lint"]["steps"]
                       if str(s.get("run", "")).strip().startswith("cargo clippy")]
        self.assertTrue(lint_clippy)
        for command in lint_clippy:
            if "sparq-reason" in command:  # the gate never lints it; test-reason does
                continue
            with self.subTest(command):
                self.assertIn(command, warm["run"])

    def test_the_full_tier_list_names_every_script_and_action_this_job_runs(self):
        """DERIVED FROM THE WORKFLOW, so the audited list cannot fall behind it: a step
        that starts running a new script makes this red until the list names the script
        (or the gate would treat a change to it as having no Rust effect)."""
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
        self.assertTrue(any(p.startswith(".github/actions/") for p in referenced))
        for path in sorted(referenced):
            with self.subTest(path):
                self.assertIsNotNone(
                    ci_fast_scope.full_tier_match(path),
                    f"{path} is run by the gate but is not on the full-tier list")

    def test_the_test_runner_version_is_pinned_wherever_it_is_installed(self):
        """.config/nextest.toml carries a table nextest does not define and a profile
        whose default-filter must intersect `-E`; both are version properties."""
        tools = [s["with"]["tool"] for job in self.jobs.values() for s in job["steps"]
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
            ci_fast_scope.Plan("gate", "quick", True, "", ["sparq-lws-core"], ["sparq-lws-core"]))
        full = ci_fast_scope.outputs(
            ci_fast_scope.Plan("gate", "full", True, "", ["sparq-lws-core"], ["sparq-lws-core"]))
        self.assertEqual((quick["lws_saml_tests"], full["lws_saml_tests"]), ("false", "true"))

    def test_the_core_crate_set_cannot_drift_from_the_selector(self):
        env = self.workflow["env"]["CORE_CRATES"].split()
        self.assertEqual([c for flag, c in zip(env, env[1:]) if flag == "-p"],
                         ci_fast_scope.CORE_CRATES)

    def test_the_ratchet_and_its_floor_are_unchanged_in_both_shapes(self):
        """The conformance block is duplicated between the gate and main's own job; the
        command and the floor must be identical in both."""
        runs = [s["run"] for job in self.jobs.values() for s in job["steps"]
                if "RATCHET=" in str(s.get("run", ""))]
        self.assertEqual(len(runs), 2)
        self.assertEqual(runs[0], runs[1])
        self.assertIn("RATCHET=1229", runs[0])
        suites = [s["run"] for job in self.jobs.values() for s in job["steps"]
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
            ci_fast_scope.outputs(ci_fast_scope.Plan("gate", "full", True, ""))["slow"],
            ci_fast_scope.slow_filterset())

    def test_the_slow_list_still_runs_on_main(self):
        """The dedicated step for the slow list must be in main's layout, not only in the
        gate's full tier."""
        for entry in ci_fast_scope.slow_tests():
            with self.subTest(entry["filter"]):
                self.assertIn(entry["main_step"],
                              [s.get("name") for s in self.jobs["test"]["steps"]])

    def test_marking_a_draft_ready_does_not_repeat_the_run(self):
        trigger = self.workflow.get("on", self.workflow.get(True))
        self.assertEqual(trigger["pull_request"]["types"], ["opened", "synchronize", "reopened"])
        for event in ("push", "merge_group", "workflow_dispatch"):
            self.assertIn(event, trigger)


if __name__ == "__main__":
    unittest.main()
