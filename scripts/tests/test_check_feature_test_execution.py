#!/usr/bin/env python3
# sq-qcnn.31: Hermetic tests for check-feature-test-execution.py.
#
# Most cases run check() on a small synthetic repository. The live tree is checked by the
# script's own --check, in the step next to this suite's in docs-quality.yml.
#
# Run:  python3 scripts/tests/test_check_feature_test_execution.py

from __future__ import annotations

import importlib.util
import json
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml_or_local_skip()
REPO_ROOT = Path(__file__).resolve().parent.parent.parent
SCRIPT = REPO_ROOT / "scripts" / "check-feature-test-execution.py"


def _load_module():
    """Import the script module from its file path."""
    spec = importlib.util.spec_from_file_location("check_fte", SCRIPT)
    assert spec and spec.loader, "could not load {}".format(SCRIPT)
    mod = importlib.util.module_from_spec(spec)
    sys.modules["check_fte"] = mod
    spec.loader.exec_module(mod)
    return mod


fte = _load_module()


# ---------------------------------------------------------------------------
# Unit tests — feature closure computation
# ---------------------------------------------------------------------------

class TestComputeClosure(unittest.TestCase):
    def test_simple_implication(self):
        table = {"a": ["b"], "b": ["c"], "c": []}
        result = fte._compute_closure(frozenset(["a"]), table)
        self.assertIn("a", result)
        self.assertIn("b", result)
        self.assertIn("c", result)

    def test_dep_ref_not_followed(self):
        table = {"a": ["dep:some-crate", "b"]}
        result = fte._compute_closure(frozenset(["a"]), table)
        self.assertIn("b", result)
        self.assertNotIn("dep:some-crate", result)

    def test_cross_crate_ref_not_followed(self):
        table = {"a": ["other-crate/feature-x", "b"]}
        result = fte._compute_closure(frozenset(["a"]), table)
        self.assertIn("b", result)
        self.assertNotIn("other-crate/feature-x", result)

    def test_already_in_closure(self):
        table = {"a": ["b"]}
        result = fte._compute_closure(frozenset(["a", "b"]), table)
        self.assertEqual(result, frozenset({"a", "b"}))

    def test_empty_enabled(self):
        table = {"a": ["b"]}
        result = fte._compute_closure(frozenset(), table)
        self.assertEqual(result, frozenset())


# ---------------------------------------------------------------------------
# Integration tests — coverage.sh FSM parser (synthetic coverage.sh snippets)
# ---------------------------------------------------------------------------

class TestCoverageFsmParser(unittest.TestCase):
    def test_comments_and_indentation(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = self._write_fake_coverage_sh(tmp, '''case "$crate" in
    sparq-first)
      # --features stale
      cargo_args+=(--features x) ;; # --features ignored
  sparq-next)
    cargo_args+=(--features y) ;;
esac
''')
            self.assertEqual(fte._parse_coverage_case_extras(path),
                             {"sparq-first": {"x"}, "sparq-next": {"y"}})

    def _write_fake_coverage_sh(self, tmpdir: str, content: str) -> Path:
        p = Path(tmpdir) / "coverage.sh"
        p.write_text(content, encoding="utf-8")
        return p

    def test_single_arm_with_features(self):
        content = textwrap.dedent("""\
        PER_COMMIT_CRATES=(
          sparq-foo
        )

        measure() {
          local crate="$1"
          case "$crate" in
            sparq-foo)
              cargo_args+=(--features bar,baz); features+=("bar" "baz") ;;
          esac
        }
        """)
        with tempfile.TemporaryDirectory() as tmpdir:
            cov_sh = self._write_fake_coverage_sh(tmpdir, content)
            extras = fte._parse_coverage_case_extras(cov_sh)
            self.assertEqual(extras.get("sparq-foo"), frozenset({"bar", "baz"}))

    def test_arm_with_no_features(self):
        content = textwrap.dedent("""\
        PER_COMMIT_CRATES=(
          sparq-bar
        )

        measure() {
          local crate="$1"
          case "$crate" in
            sparq-bar)
              if [ "$TIER" = "per-commit" ]; then
                subcmd="test"
              fi ;;
          esac
        }
        """)
        with tempfile.TemporaryDirectory() as tmpdir:
            cov_sh = self._write_fake_coverage_sh(tmpdir, content)
            extras = fte._parse_coverage_case_extras(cov_sh)
            self.assertEqual(extras.get("sparq-bar"), frozenset())

    def test_comment_crate_ref_not_matched(self):
        # Comment text "sparq-engine)" inside an arm must NOT be treated as a new arm header
        content = textwrap.dedent("""\
        PER_COMMIT_CRATES=(
          sparq-engine-serialize
        )

        measure() {
          local crate="$1"
          case "$crate" in
            sparq-engine-serialize)
              # gating it had inside sparq-engine), so a default-feature build is empty
              cargo_args+=(--features serialize-rdf); features+=("serialize-rdf") ;;
          esac
        }
        """)
        with tempfile.TemporaryDirectory() as tmpdir:
            cov_sh = self._write_fake_coverage_sh(tmpdir, content)
            extras = fte._parse_coverage_case_extras(cov_sh)
            # Only sparq-engine-serialize arm found; sparq-engine from the comment NOT added
            self.assertIn("sparq-engine-serialize", extras)
            self.assertNotIn("sparq-engine", extras)
            self.assertEqual(extras["sparq-engine-serialize"], frozenset({"serialize-rdf"}))

    def test_multiline_features(self):
        content = textwrap.dedent("""\
        PER_COMMIT_CRATES=(
          sparq-multi
        )

        measure() {
          local crate="$1"
          case "$crate" in
            sparq-multi)
              cargo_args+=(--features feat1,feat2)
              features+=("feat1" "feat2") ;;
          esac
        }
        """)
        with tempfile.TemporaryDirectory() as tmpdir:
            cov_sh = self._write_fake_coverage_sh(tmpdir, content)
            extras = fte._parse_coverage_case_extras(cov_sh)
            self.assertEqual(extras.get("sparq-multi"), frozenset({"feat1", "feat2"}))

    def test_per_commit_crates_no_comments(self):
        content = textwrap.dedent("""\
        PER_COMMIT_CRATES=(
          # this is a comment sparq-commented
          sparq-real1 sparq-real2
          sparq-real3  # another comment sparq-ignored
        )
        """)
        with tempfile.TemporaryDirectory() as tmpdir:
            cov_sh = self._write_fake_coverage_sh(tmpdir, content)
            crates = fte._parse_per_commit_crates(cov_sh)
            self.assertIn("sparq-real1", crates)
            self.assertIn("sparq-real2", crates)
            self.assertIn("sparq-real3", crates)
            self.assertNotIn("sparq-commented", crates)
            self.assertNotIn("sparq-ignored", crates)


# ---------------------------------------------------------------------------
# Whole-tree tests: check() on a small synthetic repository
# ---------------------------------------------------------------------------

WORKFLOW = """
on: {}
jobs:
  gate:
    steps:
      - run: |
{}
"""


class TreeCase(unittest.TestCase):
    """Builds a one-crate repository and runs check() on it."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.allowlist: list[dict] = []
        self.write(".github/advisory-registry.json", '{"jobs": {}}')
        self.write("scripts/coverage.sh", "")
        self.write(
            "crates/c/Cargo.toml",
            '[package]\nname = "c"\n[features]\ndefault = ["d"]\nd = []\nf = []\ng = []\n',
        )
        self.write("crates/c/src/lib.rs", "")

    def write(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def workflow(self, *lines: str, on: str = "pull_request") -> None:
        body = "\n".join("          " + line for line in lines)
        self.write(".github/workflows/w.yml", WORKFLOW.format(on, body))

    def leg(self, features: str, test: bool = True) -> None:
        self.write(
            ".github/feature-matrix.d/c.yml",
            json.dumps([{"name": "c", "crate": "c", "features": features, "test": test}]),
        )

    def findings(self) -> list[str]:
        fte._source.cache_clear()
        self.write("allow.json", json.dumps({"allowlist": self.allowlist}))
        return fte.check(
            self.root / "crates",
            self.root / ".github/feature-matrix.d",
            self.root / "scripts/coverage.sh",
            self.root / "allow.json",
            self.root / ".github/workflows",
        )[1]


class TestModuleTreeSurface(TreeCase):
    """Surface (b): cfg-gated tests inside src/ and tests/ module trees."""

    def assert_gated_on(self, features: str) -> None:
        found = self.findings()
        self.assertEqual(len(found), 1, found)
        self.assertIn('feature = "{}"'.format(features), found[0])

    def test_gate_positions(self):
        test = "#[test] fn t() {}"
        for name, lib in {
            "spaces": '# [cfg (feature = "f")] # [test] fn t() {}',
            "block comment": '#[cfg(/* reason */ feature = "f")] ' + test,
            "on the function": '#[cfg(feature = "f")] ' + test,
            "on an inline module": '#[cfg(feature = "f")] mod m { mod n { ' + test + " } }",
            "inner attribute": 'mod m { #![cfg(feature = "f")] fn x() {} ' + test + " }",
            "after another item": 'fn x() { let _ = "}"; }\n#[cfg(feature = "f")]\n' + test,
            "attribute order": '#[test] #[cfg(feature = "f")] fn t() {}',
            "async test": '#[cfg(feature = "f")] #[tokio::test(flavor = "x")] async fn t() {}',
        }.items():
            with self.subTest(name):
                self.write("crates/c/src/lib.rs", lib)
                self.assert_gated_on("f")

    def test_gate_on_an_out_of_line_module(self):
        for decl, files in {
            "mod m;": ("m.rs", "m/deep.rs"),
            "pub(crate) mod m;": ("m/mod.rs", "m/deep.rs"),
            '#[path = "other.rs"] mod m;': ("other.rs", "deep.rs"),
            'mod i { #[path = "other.rs"] mod m; }': ("i/other.rs", "i/deep.rs"),
        }.items():
            with self.subTest(decl):
                self.write("crates/c/src/lib.rs", '#[cfg(feature = "f")] ' + decl)
                self.write("crates/c/src/" + files[0], "mod deep;")
                self.write("crates/c/src/" + files[1], "#[test] fn t() {}")
                self.assert_gated_on("f")
                for file in files:
                    (self.root / "crates/c/src" / file).unlink()

    def test_whole_file_gates_in_tests(self):
        """An inner attribute is evaluated like any other gate, not read as "needs them all"."""
        self.write(
            "crates/c/tests/it.rs", '#![cfg(any(feature = "f", feature = "g"))]\n#[test] fn t() {}'
        )
        self.assertEqual(len(self.findings()), 1)
        self.leg("g")
        self.assertEqual(self.findings(), [])
        self.write("crates/c/tests/it.rs", '#![cfg(not(feature = "f"))]\n#[test] fn t() {}')
        self.assertEqual(self.findings(), [])
        self.leg("f")
        self.assert_gated_on("f")

    def test_a_target_with_required_features(self):
        manifest = (self.root / "crates/c/Cargo.toml").read_text(encoding="utf-8")
        for section in ("test", "bench"):
            with self.subTest(section):
                self.write(
                    "crates/c/Cargo.toml",
                    manifest + '[[{}]]\nname = "it"\nrequired-features = ["f"]\n'.format(section),
                )
                self.write("crates/c/tests/it.rs", "#[test] fn t() {}")
                self.assertEqual(
                    fte.scan_required_features(self.root / "crates"), [("c", section, "it", ["f"])]
                )
                self.leg("g")
                self.assert_gated_on("f")
                self.leg("f")
                self.assertEqual(self.findings(), [])

    def test_nested_gates_must_all_hold(self):
        self.write("crates/c/src/lib.rs",
                   '#[cfg(feature = "f")] mod a { #[cfg(feature = "g")] mod b { #[test] fn t() {} } }')
        for leg, findings in (("f", 1), ("g", 1), ("f,g", 0)):
            with self.subTest(leg):
                self.leg(leg)
                self.assertEqual(len(self.findings()), findings)

    def test_a_leg_covers_what_its_features_imply(self):
        self.write("crates/c/Cargo.toml", '[package]\nname = "c"\n[features]\na = ["f"]\nf = []\n')
        self.write("crates/c/src/lib.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        self.leg("a")
        self.assertEqual(self.findings(), [])

    def test_an_unresolved_module_is_an_error(self):
        self.write("crates/c/src/lib.rs", "mod gone;")
        with self.assertRaises(FileNotFoundError):
            self.findings()

    def test_text_that_is_not_a_gated_test(self):
        self.write(
            "crates/c/src/lib.rs",
            '// #[cfg(feature = "f")] #[test] fn a() {}\n'
            '/* #[cfg(feature = "f")] #[test] fn b() {} */\n'
            'const S: &str = r#"#[cfg(feature = "f")] #[test] fn c() {}"#;\n'
            '#[cfg(feature = "f")] fn helper() {}\n'
            "#[test] fn ungated() {}\n",
        )
        self.assertEqual(self.findings(), [])

    def test_expressions_are_evaluated_not_flattened(self):
        self.leg("f")
        for expr, covered in {
            'any(feature = "f", feature = "g")': True,
            'all(feature = "f", feature = "g")': False,
            'not(feature = "g")': True,
            'not(feature = "f")': False,
            'all(test, unix, feature = "f")': True,
            'not(any(feature = "g", feature = "f"))': False,
            'not(all(feature = "g", feature = "f"))': True,
        }.items():
            with self.subTest(expr):
                self.write("crates/c/src/lib.rs", "#[cfg({})] #[test] fn t() {{}}".format(expr))
                self.assertEqual(self.findings() == [], covered)

    def test_a_leg_that_runs_no_tests_is_no_executor(self):
        self.write("crates/c/src/lib.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        self.leg("f")
        self.assertEqual(self.findings(), [])
        self.leg("f", test=False)
        self.assert_gated_on("f")

    def test_an_allowlist_entry_must_still_be_needed(self):
        self.write("crates/c/src/lib.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        entry = {"crate": "c", "test": "src/lib.rs", "features": ["f"], "reason": "r"}
        self.allowlist = [entry]
        self.assertEqual(self.findings(), [])
        for other in ({"test": "src/x.rs"}, {"features": ["f", "g"]}, {"crate": "x"}):
            with self.subTest(other):
                self.allowlist = [{**entry, **other}]
                self.assertEqual(len(self.findings()), 2)  # UNMAPPED and STALE
        self.allowlist = [entry]
        self.leg("f")
        self.assertEqual(len(self.findings()), 1)
        self.assertIn("STALE", self.findings()[0])

    def test_allowlist_needs_a_written_reason(self):
        self.write("crates/c/src/lib.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        self.allowlist = [{"crate": "c", "test": "src/lib.rs", "features": ["f"], "reason": "  "}]
        with self.assertRaises(SystemExit):
            self.findings()


class TestRemedies(TreeCase):
    """A finding names the exact leg or step to add, and adding it clears the finding."""

    def fix(self) -> str:
        found = self.findings()
        self.assertEqual(len(found), 1, found)
        return found[0].partition("Fix: ")[2]

    def test_a_leg(self):
        self.write("crates/c/src/lib.rs", '#[cfg(all(feature = "g", feature = "f"))] mod m;')
        self.write("crates/c/src/m.rs", "#[test] fn t() {}")
        self.write("crates/c/tests/it.rs", '#![cfg(all(feature = "f", feature = "g"))] #[test] fn t() {}')
        fix = self.fix()  # one remedy for both files
        self.assertIn("create .github/feature-matrix.d/c.yml", fix)
        self.assertIn("feature-matrix-legnames.golden.txt", fix)
        leg = "".join(line[6:] + "\n" for line in fix.splitlines()[1:5])
        self.write(".github/feature-matrix.d/c.yml", leg)
        self.assertEqual(self.findings(), [])
        self.leg("f")
        self.assertIn("add this leg to .github/feature-matrix.d/c.yml", self.fix())

    def test_a_step_when_a_default_feature_must_be_off(self):
        gate = '#[cfg(all(not(feature = "d"), feature = "f"))] #[test] fn t() {}'
        self.leg("f")
        for file, target in {
            "src/lib.rs": "--lib", "src/main.rs": "--bins", "tests/it.rs": "--test it"
        }.items():
            with self.subTest(file):
                self.write("crates/c/" + file, gate)
                fix = self.fix()
                command = "cargo test -p c --no-default-features --features f " + target
                self.assertIn("run: " + command + "\n", fix + "\n")
                self.assertNotIn("add this leg", fix)
                self.workflow(command)
                self.assertEqual(self.findings(), [])
                self.workflow("true")
                self.write("crates/c/" + file, "")

    def test_a_gate_that_cannot_hold(self):
        self.write("crates/c/src/lib.rs", '#[cfg(all(feature = "f", not(feature = "f")))] #[test] fn t() {}')
        self.assertIn("no feature set satisfies", self.fix())

    def test_a_suite(self):
        for run in ("python3 scripts/tests/test_x.py", "bash scripts/tests/test_x.sh"):
            suite = run.split()[1]
            with self.subTest(suite):
                self.write(suite, "")
                fix = self.fix()
                self.assertIn("docs-quality.yml", fix)
                self.assertTrue(fix.endswith("run: " + run), fix)
                self.workflow(fix.partition("run: ")[2])
                self.assertEqual(self.findings(), [])
                (self.root / suite).unlink()

    def test_an_npm_script(self):
        self.write("js/p/package.json", '{"scripts": {"test": "x"}}')
        self.assertTrue(self.fix().endswith("run: npm run test\n      working-directory: js/p"))


class TestWorkflowExecutors(TreeCase):
    """`cargo test` lines in gating workflows count for exactly what they run."""

    def covered(self, line: str, on: str = "pull_request") -> bool:
        self.workflow(line, on=on)
        return self.findings() == []

    def test_lib_test(self):
        self.write("crates/c/src/lib.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        for line, credited in {
            "true # cargo test -p c --features f": False,
            "printf 'cargo test -p c --features f'": False,
            "cargo test -p c --features f # || true": True,
            "cargo test -p c --features f": True,
            "cargo test -p c --features f --lib 2>&1 | tee log": True,
            "cargo test --workspace --features c/f": True,
            "cargo nextest run -p c --features d,f -E 'not binary(slow)'": True,
            "cargo test -p c --features f -- --test-threads=1": True,
            "cargo test -p c -F f": True,
            "cargo test -p c --all-features": True,
            "cargo test --workspace --exclude x --features c/f": True,
            "cargo test --workspace --exclude c --features c/f": False,
            "cargo test -p c --features f || true": False,
            "cargo test -p c --features f || { rc=$?; exit 1; }": True,
            "cargo test -p c": False,
            "cargo test -p other --features f": False,
            "cargo test -p c --features f --test it": False,
            "cargo test -p c --features f --bins": False,
            "cargo test -p c --features f --no-run": False,
            "cargo test -p c --features f --doc": False,
            "cargo test -p c --features f some_filter": False,
            "cargo test -p c --features f -- --ignored": False,
            "cargo nextest run -p c --features f -E 'test(x)'": False,
            "cargo test --manifest-path x/Cargo.toml -p c --features f": False,
            'cargo test -p c --features "$FEATURES"': False,
            "echo cargo test -p c --features f": False,
            "# cargo test -p c --features f": False,
        }.items():
            with self.subTest(line):
                self.assertEqual(self.covered(line), credited)

    def test_continuation_and_env_are_expanded(self):
        self.write("crates/c/src/lib.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        self.write(
            ".github/workflows/w.yml",
            "on: push\njobs:\n  j:\n    env: {FEATURES: f}\n    steps:\n      - run: |\n"
            '          cargo test -p c \\\n            --features "$FEATURES"\n',
        )
        self.assertEqual(self.findings(), [])

    def test_no_default_features(self):
        self.write("crates/c/src/lib.rs", '#[cfg(not(feature = "d"))] #[test] fn t() {}')
        self.assertFalse(self.covered("cargo test -p c"))
        self.assertTrue(self.covered("cargo test -p c --no-default-features"))
        unknown = 'cargo test -p c --no-default-features --features "$FEATURES"'
        self.assertFalse(self.covered(unknown))

    def test_integration_test_target(self):
        self.write("crates/c/tests/it.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        self.assertTrue(self.covered("cargo test -p c --features f --test it"))
        self.assertFalse(self.covered("cargo test -p c --features f --test other"))
        # The filter may name this binary, so such a run counts for lib and bin targets only.
        self.assertFalse(self.covered("cargo nextest run -p c --features f -E 'not binary(it)'"))

    def test_bin_target_needs_a_run_that_reaches_it(self):
        self.write("crates/c/src/main.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        self.assertFalse(self.covered("cargo test -p c --features f --lib"))
        self.assertIn("in a bin target", self.findings()[0])
        self.assertTrue(self.covered("cargo test -p c --features f --bins"))

    def test_named_binary_only_covers_itself(self):
        self.write("crates/c/src/bin/tool.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        self.assertTrue(self.covered("cargo test -p c -F f --bin tool"))
        self.assertFalse(self.covered("cargo test -p c -F f --bin other"))

    def test_bench_is_not_a_same_named_test(self):
        self.write("crates/c/Cargo.toml", '[package]\nname = "c"\n[features]\nf = []\n'
                   '[[bench]]\nname = "it"\nrequired-features = ["f"]\n')
        self.assertFalse(self.covered("cargo test -p c -F f --test it"))
        self.assertTrue(self.covered("cargo test -p c -F f --bench it"))

    def test_yaml_extension(self):
        self.write("crates/c/src/lib.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        self.workflow("cargo test -p c -F f")
        path = self.root / ".github/workflows/w.yml"
        path.rename(path.with_suffix(".yaml"))
        self.assertEqual(self.findings(), [])

    def test_runs_that_do_not_gate(self):
        self.write("crates/c/src/lib.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        line = "cargo test -p c --features f"
        self.assertFalse(self.covered(line, on="workflow_dispatch"))
        self.assertTrue(self.covered(line, on="{workflow_dispatch: {}, schedule: []}"))
        # scripts/post_merge_batch.py starts the workflows of this table on main, no others.
        self.write("ci/post-merge.toml", '[[suite]]\nworkflow = "other.yml"\nhours = 3\n')
        self.assertFalse(self.covered(line, on="workflow_dispatch"))
        self.write("ci/post-merge.toml", '[[suite]]\nworkflow = "w.yml"\nhours = 3\n')
        self.assertTrue(self.covered(line, on="workflow_dispatch"))
        self.write(
            ".github/advisory-registry.json",
            '{"jobs": {"x": {"workflow": "w.yml", "job_id": "gate"}}}',
        )
        self.assertFalse(self.covered(line))

    def test_a_failure_discarded_on_the_next_line(self):
        self.write("crates/c/src/lib.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        for tail, runs in (("", True), (" ||\n          true", False)):
            with self.subTest(tail):
                self.write(".github/workflows/w.yml",
                           "on: push\njobs:\n  j:\n    steps:\n      - run: |\n"
                           "          cargo test -p c --features f" + tail + "\n")
                self.assertEqual(self.findings() == [], runs)

    def test_steps_and_jobs_that_cannot_fail_the_run(self):
        self.write("crates/c/src/lib.rs", '#[cfg(feature = "f")] #[test] fn t() {}')
        step = "{run: cargo test -p c --features f, KEY}"
        job = "on: push\njobs:\n  j:\n    JOB\n    steps: [STEP]\n"
        for key, runs in {
            "timeout-minutes: 3": True,
            "if: always()": True,
            "if: false": False,
            "if: '${{ false }}'": False,
            "continue-on-error: false": True,
            "continue-on-error: true": False,
        }.items():
            for where in ("STEP", "JOB"):
                with self.subTest(key=key, where=where):
                    text = job.replace("JOB", key if where == "JOB" else "timeout-minutes: 3")
                    text = text.replace(
                        "STEP", step.replace("KEY", key if where == "STEP" else "id: x")
                    )
                    self.write(".github/workflows/w.yml", text)
                    self.assertEqual(self.findings() == [], runs)


class TestScriptAndNpmSuites(TreeCase):
    """Surfaces (c) and (d): suites outside cargo need a step that runs them."""

    def assert_run_by(self, cases: dict[str, bool]) -> None:
        for line, runs in cases.items():
            with self.subTest(line):
                self.workflow(line)
                found = self.findings()
                self.assertEqual(found == [], runs, found)

    def test_python_suite(self):
        self.write("scripts/tests/test_x.py", "")
        self.write("scripts/tests/fixtures/test_data.py", "")
        self.assert_run_by({
            "true # python3 scripts/tests/test_x.py": False,
            "printf '%s' python3 scripts/tests/test_x.py": False,
            "python3 scripts/tests/test_x.py | tee log || true": False,
            "python3 scripts/tests/test_x.py": True,
            "python3 -m unittest scripts/tests/test_x.py": True,
            "python3 -m unittest discover -s scripts/tests -p 'test_*.py'": True,
            "python3 -m unittest discover -s scripts -p 'test_*.py'": False,
            "python3 -m py_compile scripts/tests/test_x.py": False,
            "python3 scripts/tests/test_y.py": False,
            "python3 -m unittest scripts/tests/test_y.py scripts/tests/test_x.py": True,
            "pytest -q scripts/tests/test_x.py": True,
            "cd scripts && python3 'tests/test_x.py'": True,
            "if ! timeout 60 python3 scripts/tests/test_x.py; then": True,
            "python3 scripts/run.py scripts/tests/test_x.py": False,
            "# python3 scripts/tests/test_x.py": False,
        })

    def test_quoted_script_path(self):
        self.write("scripts/two words/test_x.py", "")
        self.assert_run_by({'python3 "scripts/two words/test_x.py"': True})
        self.workflow("true")
        self.assertIn("python3 'scripts/two words/test_x.py'", self.findings()[0])

    def test_shell_suite(self):
        self.write("scripts/tests/test_x.sh", "")
        self.assert_run_by({
            "bash scripts/tests/test_x.sh": True,
            "bash -e scripts/tests/test_x.sh": True,
            "A=1 ./scripts/tests/test_x.sh": True,
            "bash -n scripts/tests/test_x.sh": False,
            "shellcheck scripts/tests/test_x.sh": False,
        })

    def test_npm_package(self):
        self.write("js/p/package.json", '{"name": "@o/p", "scripts": {"test:unit": "x", "build": "y"}}')
        self.write("js/p/node_modules/q/package.json", '{"scripts": {"test": "x"}}')
        self.assert_run_by({
            "npm run build": False,
            "npm run test:unit": False,
            "node --test js/p/a.test.mjs": True,
            "cd js/p && npm run test:unit": True,
            "npm --prefix js/p run test:unit": True,
            "npm run test:unit -w js/p": True,
            "npm run test:unit --workspace=@o/p": True,
            "npm run test:unit:x -w js/p": False,
        })
        for cwd, runs in {"js/p": True, "js": False}.items():
            with self.subTest(cwd):
                self.write(
                    ".github/workflows/w.yml",
                    "on: push\njobs:\n  j:\n    defaults: {run: {working-directory: " + cwd
                    + "}}\n    steps:\n      - run: npm run test:unit\n",
                )
                self.assertEqual(self.findings() == [], runs)

    def test_npm_files_without_a_test_script(self):
        self.write("package.json", "{}")
        self.write("packages/p/package.json", '{"scripts": {"build": "x"}}')
        for file in ("test/smoke.mjs", "tests/check.cjs", "src/a.test.ts", "b.spec.js",
                     "src/__tests__/view.tsx"):
            with self.subTest(file):
                self.write("packages/p/" + file, "")
                found = self.findings()
                self.assertEqual(len(found), 1, found)
                self.assertIn("packages/p", found[0])
                self.assertIn(file, found[0])
                self.assertIn("test:unit", found[0])
                (self.root / "packages/p" / file).unlink()

    def test_only_the_package_that_owns_a_test_needs_a_script(self):
        self.write("package.json", "{}")
        for file in ("node_modules/x.test.js", "fixtures/a.spec.ts", "tests/w3c/s/c.js", "target/b.test.mjs",
                     "tests/README.md", "src/latest.js", "packages/p/test/check.js"):
            self.write(file, "")
        self.write("packages/p/package.json", '{"scripts": {"test": "node --test"}}')
        self.workflow("npm test -w packages/p")
        self.assertEqual(self.findings(), [])

    def test_npm_exception_covers_one_file_until_a_script_exists(self):
        self.write("package.json", "{}")
        self.write("bench/a.test.mjs", "")
        self.assertEqual(len(self.findings()), 1)
        self.allowlist = [{"package": ".", "test": "bench/a.test.mjs", "reason": "Standalone"}]
        self.assertEqual(self.findings(), [])
        self.write("bench/b.test.mjs", "")
        found = self.findings()
        self.assertEqual(len(found), 1, found)
        self.assertIn("b.test.mjs", found[0])
        self.write("package.json", '{"scripts": {"test:unit": "node --test"}}')
        self.workflow("npm run test:unit")
        self.assertIn("STALE", self.findings()[0])

    def test_npm_exception_needs_a_reason(self):
        self.write("package.json", "{}")
        self.write("a.test.js", "")
        self.allowlist = [{"package": ".", "test": "a.test.js", "reason": "  "}]
        with self.assertRaisesRegex(SystemExit, "written reason"):
            self.findings()


# ---------------------------------------------------------------------------
# The --self-test the nightly matrix job runs
# ---------------------------------------------------------------------------

class TestSelfTest(unittest.TestCase):
    def test_reports_the_negative_fixture(self):
        self.assertTrue(fte.run_self_test(fte.FIXTURE_CRATES_DIR))

    def test_fails_when_the_fixture_is_clean(self):
        with tempfile.TemporaryDirectory() as tmp:
            crates = Path(tmp) / "crates"  # its parent is the tree the check walks
            crates.mkdir()
            self.assertFalse(fte.run_self_test(crates))


if __name__ == "__main__":
    unittest.main(verbosity=2)
