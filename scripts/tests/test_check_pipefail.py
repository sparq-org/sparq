"""Run the pipefail check in a local index with no commits or remote."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _side_checks  # noqa: E402
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()
CHECK = "scripts/check-pipefail.py"
TEST = "scripts/tests/test_check_pipefail.py"


class Pipelines(unittest.TestCase):
    def test_multiline_pattern_and_quoted_example(self):
        import runpy

        findings = runpy.run_path(str(_side_checks.ROOT / CHECK))["findings"]
        self.assertEqual(list(findings(1, "echo 'example\nx | grep -q y\nend'")), [])
        self.assertEqual([n for n, _, _ in findings(1, "cat <<EOF\ndon't\nEOF\nx | grep -q y\n")], [4])
        for grep in ("egrep", "fgrep", "ggrep"):
            script = f"x | {grep} -e 'one\ntwo' -q"
            self.assertEqual([n for n, _, _ in findings(5, script)], [5])


class Pipefail(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        (self.root / "scripts").mkdir()
        shutil.copyfile(_side_checks.ROOT / CHECK, self.root / CHECK)

    def scan(self, files, expected):
        for name, text in files.items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        subprocess.run(["git", "add", "--", *files], cwd=self.root, check=True)
        result = subprocess.run([sys.executable, CHECK], cwd=self.root, capture_output=True, text=True)
        self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
        self.assertEqual(result.stderr, "")
        return result.stdout.splitlines()

    def test_quiet_options_and_continuations(self):
        commands = [f"producer|grep {flags} needle" for flags in (
            "-q", "-qF", "-Eq", "-ixqF", "-qzP", "-F -q", "--quiet", "--silent",
            "-e needle -q", "--color=never -nq", "'-q'", "--qui", "--sil")]
        commands += [
            'if ! producer |& grep -iq needle; then exit 1; fi',
            'answer="$(producer | grep -q needle)"',
            'producer | LC_ALL=C /usr/bin/grep -Fq needle',
            'producer | command -p grep --silent needle',
            'producer | command -- grep --quiet>/dev/null needle',
            r'producer | \grep -Fq needle',
            "echo '|#' | grep -q needle",
            'producer | grep -e one#two -q',
            'producer | env LANGUAGE= grep -Fq needle',
            'producer | \\\n  grep -qx needle',
            'producer \\\n  | grep \\\n  -i -q needle',
            'producer |\n    grep --quiet needle',
            'producer | # note\n  # another note\n  grep -qi needle',
            'producer |# note\n  grep -qi needle',
            'producer | # note \\\n  grep -qi needle',
            'producer | grep -E\\\nq needle',
            'producer | grep -q needle \\\n',
        ]
        name = "bench/new script.sh"
        out = self.scan({name: "\n".join(commands)}, 1)
        line = 1
        self.assertEqual(len(out), len(commands), out)
        for cmd, report in zip(commands, out):
            self.assertTrue(report.startswith(f"{name}:{line}: piped grep -q"), (cmd, report))
            line += 1 + cmd.count("\n")

    def test_files_strings_comments_and_draining_grep_are_safe(self):
        (self.root / "untracked.sh").write_text("x | grep -q x")
        out = self.scan({"safe.sh": r"""
            # x | grep --quiet y
            echo 'x | grep -q y'
            echo "x | grep -Fq y"  # x | grep -q y
            test -s f || grep -q y f
            grep -qi y <<< "$data"
            grep -q y f | cat
            x | grep -F y >/dev/null && grep -q y f
            x | grep -s -- -q
            x | grep -e -q
            x | grep -Ef -q
            x | grep --regexp=quiet
            echo "text $(date) | grep -q needle"
            x | grep -e 'first
            second' >/dev/null
        """, "notes.md": "x | grep -q x"}, 0)
        self.assertEqual(out, [])

    def test_step_bodies_across_shell_defaults(self):
        workflow = """jobs:
  test:
    steps:
      - name: x | grep -q name
        run: producer | grep -q y
      - shell: bash
        run: |
          producer | \\
            grep -Eq y
      - uses: ./local
        with:
          run: x | grep -q input
"""
        inherited = """defaults:
  run: {shell: bash}
jobs:
  first:
    steps:
      - run: producer | grep -q y
  second:
    defaults:
      run: {shell: bash}
    steps:
      - run: producer | grep -iq y
"""
        action = """runs:
  using: composite
  steps:
    - shell: bash
      run: >-
        producer |
        grep --silent y
"""
        files = {".github/workflows/test.yaml": workflow, ".github/workflows/defaults.yml": inherited,
                 ".github/actions/new/action.yml": action,
                 "packages/new/action.yaml": action, "action.yml": action,
                 "other/action.yml": action.replace("composite", "node24")}
        out = self.scan(files, 1)
        self.assertCountEqual([row.split(": ")[0] for row in out], [
            ".github/workflows/test.yaml:5", ".github/workflows/test.yaml:8",
            ".github/workflows/defaults.yml:6", ".github/workflows/defaults.yml:11",
            ".github/actions/new/action.yml:6", "packages/new/action.yaml:6", "action.yml:6",
        ])

    def test_only_a_real_comment_with_a_reason_allows_one_line(self):
        cmd = "x | grep -q y"
        out = self.scan({"test.sh": "\n".join([
            cmd + " # pipefail-allow: single record", cmd, cmd + " # pipefail-allow:   ",
            cmd + ' "# pipefail-allow: quoted"', "# pipefail-allow: detached", cmd,
        ])}, 1)
        self.assertEqual(out[0], "test.sh:1: allowed: single record")
        self.assertEqual([row.split(": ")[0] for row in out[1:]],
                         ["test.sh:2", "test.sh:3", "test.sh:4", "test.sh:6"])

    def test_release_exception_is_exact_visible_and_single_use(self):
        path = ".github/workflows/release.yml"
        header = "jobs:\n  build:\n    steps:\n      - run: |\n"
        digest = """          if ! printf '%s' "$digest" | grep -Eq '^[0-9a-f]{64}$' || [ -z "$name" ]; then\n"""
        out = self.scan({path: header + digest}, 0)
        self.assertEqual(out, [f"{path}:5: allowed: release digest check reads a single field"])
        out = self.scan({path: header + digest.replace("$digest", "$log") + digest * 2,
                         ".github/workflows/other.yml": header + digest}, 1)
        self.assertEqual([row for row in out if "allowed:" in row],
                         [f"{path}:6: allowed: release digest check reads a single field"])
        self.assertCountEqual([row.split(": ")[0] for row in out if "allowed:" not in row],
                              [f"{path}:5", f"{path}:7", ".github/workflows/other.yml:5"])

    def test_both_commands_run_for_each_input(self):
        doc = yaml.safe_load(_side_checks.WORKFLOW.read_text(encoding="utf-8"))
        for script in (CHECK, TEST):
            needs = _side_checks.needs_of(f"python3 {script}", doc)
            for path in (CHECK, TEST, "root.sh", "hwrun/new.sh", "bench/a/b/test.sh",
                         ".github/workflows/new.yml", ".github/workflows/new.yaml",
                         ".github/actions/new/action.yml", "packages/x/action.yaml", "action.yml"):
                plan = _side_checks.side_checks.Plan(paths=(path,))
                self.assertTrue(needs and plan.reaches(needs), (script, path))


if __name__ == "__main__":
    unittest.main()
