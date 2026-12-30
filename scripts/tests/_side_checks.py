"""How .github/workflows/docs-quality.yml runs one command, for the tests that pin their own.

A suite that no gating job runs is a comment. `needs_of` reads the list of the one side job
and fails unless the command stands there by itself, in a step and a job that cannot be
skipped, told to go on after a failure, or read as advisory.
"""
from __future__ import annotations

from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
import side_checks  # noqa: E402

WORKFLOW = ROOT / ".github/workflows/docs-quality.yml"
SHELL = "python3 scripts/side_checks.py run {0}"


def commands(doc: dict) -> list[side_checks.Command]:
    """Every command of the list, once the job and the step around it are known to gate."""
    triggers = doc.get("on", doc.get(True))
    assert triggers["pull_request"] == {"types": ["opened", "synchronize", "reopened"]}, (
        "the job must start on every pull request and every push to one")
    assert "merge_group" in triggers and "workflow_dispatch" in triggers, "a trigger is gone"
    job = doc["jobs"]["quick-gates"]
    assert "if" not in job and "needs" not in job, "the job can be skipped"
    assert "continue-on-error" not in job, "the job swallows failures"
    assert not re.search(r"advisory|informational|non-blocking", job["name"], re.I), job["name"]
    steps = [step for step in job["steps"] if step.get("shell") == SHELL]
    assert len(steps) == 1, "the list of checks is one step"
    assert "if" not in steps[0] and "continue-on-error" not in steps[0], (
        "the list of checks can be skipped or swallows failures")
    return side_checks.read_commands(steps[0]["run"])


def needs_of(command: str, doc: dict) -> list[str] | None:
    """The `# needs:` of a command of the list; None when it runs on every change."""
    found = [entry for entry in commands(doc) if entry.line == command]
    assert len(found) == 1, f"the list must hold `{command}` once, by itself"
    assert not found[0].in_ci_fast, f"on a pull request the list leaves `{command}` to ci-fast"
    return found[0].needs
