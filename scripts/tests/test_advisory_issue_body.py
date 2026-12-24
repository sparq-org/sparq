#!/usr/bin/env python3
"""The tracking issue names every finding and stays inside GitHub's size limit."""
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "scripts/advisory-issue-body.py"
spec = importlib.util.spec_from_file_location("advisory_issue_body", SCRIPT)
body = importlib.util.module_from_spec(spec)
spec.loader.exec_module(body)


def finding(kind, title, package, advisory=""):
    lines = [
        f"error[{kind}]: {title}",
        "    ┌─ /home/runner/work/sparq/sparq/Cargo.lock:125:1",
        "    │",
        f"125 │ {package} registry+https://github.com/rust-lang/crates.io-index",
        "    │ ━━━━━━━━━━━━━ security vulnerability detected",
        "    │",
    ]
    if advisory:
        lines += [f"    ├ ID: {advisory}", f"    ├ Advisory: https://rustsec.org/advisories/{advisory}"]
    # The bulk of a real report: prose and a dependency tree.
    lines += ["      A long description of the problem.", f"    ├ {package}", "      └── parent v1.0.0"]
    return "\n".join(lines)


def graph(manifest, *findings):
    return "\n".join([f"Dependency graph: {manifest} (deny-advisories)", *findings, "advisories FAILED"])


class IssueBody(unittest.TestCase):
    def test_one_row_per_finding_with_every_affected_lockfile(self):
        report = "\n".join([
            graph("Cargo.toml",
                  finding("vulnerability", "Bad | thing by @someone", "alpha 1.0.0", "RUSTSEC-2026-0001"),
                  "warning[advisory-not-detected]: advisory was not encountered",
                  "62 │   { id = \"RUSTSEC-2020-0009\", reason = \"unused\" },"),
            graph("proof-methods/Cargo.toml",
                  finding("vulnerability", "Bad | thing by @someone", "alpha 1.0.0", "RUSTSEC-2026-0001"),
                  finding("yanked", "detected yanked crate (try `cargo update -p beta`)", "beta 2.0.0")),
        ])
        text = body.render(report, "https://example.org/run/1")
        rows = [line for line in text.splitlines() if line.startswith("| `")]
        self.assertEqual(rows, [
            "| `alpha 1.0.0` | RUSTSEC-2026-0001 | Bad \\| thing by @\u200bsomeone "
            "| `Cargo.toml`, `proof-methods/Cargo.toml` |",
            "| `beta 2.0.0` | yanked | yanked from the registry | `proof-methods/Cargo.toml` |",
        ])
        self.assertIn("https://example.org/run/1", text)
        self.assertNotIn("RUSTSEC-2020-0009", text)

    def test_a_lockfile_that_could_not_be_checked_is_listed(self):
        report = graph("fuzz/Cargo.toml", "error: cannot update the lock file because --locked was passed")
        self.assertIn("- Not checked: `fuzz/Cargo.toml: error: cannot update", body.render(report, "url"))
        self.assertIn("No finding could be read", body.render("Killed", "url"))

    def test_a_huge_report_fits_and_says_what_is_missing(self):
        report = graph("Cargo.toml", *(
            finding("vulnerability", "x" * 100, f"crate{i} 1.0.0", f"RUSTSEC-2026-{i:04}") for i in range(2000)
        ))
        self.assertGreater(len(report), 200_000)
        text = body.render(report, "url")
        self.assertLessEqual(len(text), body.LIMIT)
        kept = sum(line.startswith("| `") for line in text.splitlines())
        self.assertGreater(kept, 100)
        self.assertIn(f"_{2000 - kept} more lines are only in the job log._", text)
        self.assertIn("maintained idempotently", text)

    def test_command_reads_the_report_from_a_file(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "report.txt"
            path.write_text(graph("Cargo.toml", finding("yanked", "detected", "beta 2.0.0")), encoding="utf-8")
            out = subprocess.run([sys.executable, str(SCRIPT), str(path), "--run-url", "url"],
                                 check=True, capture_output=True, text=True).stdout
        self.assertIn("| `beta 2.0.0` | yanked |", out)

    def test_workflow_passes_the_report_through_files_only(self):
        workflow = (REPO / ".github/workflows/dependency-monitoring.yml").read_text(encoding="utf-8")
        self.assertIn('scripts/advisory-issue-body.py "$RUNNER_TEMP/deny-report.txt"', workflow)
        self.assertIn("readFileSync(`${process.env.RUNNER_TEMP}/advisory-issue.md`", workflow)
        # A step output or environment variable cannot hold the whole report.
        self.assertNotIn("steps.deny.outputs.report", workflow)


if __name__ == "__main__":
    unittest.main()
