#!/usr/bin/env python3
"""Every runner label a workflow asks for is one GitHub still provides.

A retired image does not fail a job — the job is never scheduled, and the run ends
`cancelled`. That reads like a replaced run, so it hides: `gui.yml`'s arm64 leg asked for
`macos-14` after GitHub retired it, every other job of the run succeeded, and the run's
only mark was `cancelled`. Nothing was red and nothing was green.

Which images exist, and which have been retired, is published by GitHub in the
`actions/runner-images` repository and nowhere in this repo. So this list is maintained by
hand: when a job wants a label that is not here, check there that the image is current
before adding it, and when an image is retired, delete it here — the test then names every
job that still asks for it.

The labels are read from everywhere a job can name one: `runs-on` itself, the matrix key
`runs-on` interpolates (including `include:` rows and a `fromJSON` matrix), and the
reusable-workflow or dispatch input it interpolates, with every caller's `with:`. An
expression this file cannot resolve to a literal is a failure, not a skip: an unreadable
runner source is exactly the hole this test exists to close. The one thing out of reach is
the label an operator types into a `workflow_dispatch` input at run time; the declared
default is checked instead.
"""
from __future__ import annotations

import json
from pathlib import Path
import re
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _yaml_seam import yaml_or_local_skip  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github/workflows"

ALLOWED = frozenset({
    "ubuntu-latest",
    "ubuntu-24.04",
    "ubuntu-24.04-arm",
    "macos-latest",
    "macos-15",
    "macos-15-intel",
    "windows-latest",
})

EXPRESSION = re.compile(r"\$\{\{(.+?)\}\}", re.S)
MATRIX_REF = re.compile(r"^\s*matrix\.([A-Za-z0-9_-]+)(?:\.([A-Za-z0-9_-]+))?\s*$")
INPUT_REF = re.compile(r"^\s*inputs\.([A-Za-z0-9_-]+)\s*$")
FROM_JSON = re.compile(r"fromJSON\(\s*'(.+?)'\s*\)", re.S)
QUOTED = re.compile(r"'([^']*)'")
# A label this file would recognise as naming a hosted image, used only to pick the
# literals out of an expression that builds one. Deliberately narrow.
LOOKS_LIKE_A_LABEL = re.compile(r"^(?:ubuntu|macos|windows)(?:-[A-Za-z0-9.]+)+$")


def workflows() -> dict[str, dict]:
    yaml = yaml_or_local_skip(whole_file=False)
    return {p.name: yaml.safe_load(p.read_text(encoding="utf-8"))
            for p in sorted(WORKFLOWS.glob("*.yml"))}


def triggers(data: dict) -> dict:
    """`on:`, which PyYAML reads as the boolean True."""
    return data.get("on") or data.get(True) or {}


def declared_inputs(data: dict) -> dict:
    merged = {}
    for event in ("workflow_call", "workflow_dispatch"):
        block = triggers(data).get(event) or {}
        if isinstance(block, dict):
            merged.update(block.get("inputs") or {})
    return merged


def passed_inputs(name: str, every: dict[str, dict]) -> dict[str, set[str]]:
    """Every `with:` value any caller of `name` passes, by input name."""
    given: dict[str, set[str]] = {}
    for data in every.values():
        for job in (data.get("jobs") or {}).values():
            if not isinstance(job, dict):
                continue
            uses = job.get("uses")
            if not isinstance(uses, str) or not uses.endswith(f"/{name}"):
                continue
            for key, value in (job.get("with") or {}).items():
                if isinstance(value, str):
                    given.setdefault(key, set()).add(value)
    return given


def matrix_of(job: dict) -> dict:
    strategy = job.get("strategy") or {}
    matrix = strategy.get("matrix")
    if isinstance(matrix, str):
        found = FROM_JSON.search(matrix)
        if not found:
            return {}
        try:
            parsed = json.loads(found.group(1))
        except json.JSONDecodeError:
            return {}
        # A bare `fromJSON` matrix is a list of rows: the same shape as `include`.
        return {"include": parsed} if isinstance(parsed, list) else parsed
    return matrix if isinstance(matrix, dict) else {}


def from_matrix(matrix: dict, key: str, field: str | None) -> set[str]:
    """Values of `matrix.<key>[.<field>]`, from the key's own list and `include:` rows."""
    found: set[str] = set()
    rows = list(matrix.get(key) or []) if isinstance(matrix.get(key), list) else []
    for row in rows:
        if field and isinstance(row, dict):
            if isinstance(row.get(field), str):
                found.add(row[field])
        elif not field and isinstance(row, str):
            found.add(row)
    for row in matrix.get("include") or []:
        if not isinstance(row, dict):
            continue
        value = row.get(key)
        if field and isinstance(value, dict) and isinstance(value.get(field), str):
            found.add(value[field])
        elif not field and isinstance(value, str):
            found.add(value)
    return found


def resolve(expression: str, job: dict, data: dict, name: str,
            every: dict[str, dict]) -> set[str]:
    """Literal labels an interpolated `runs-on` can take, or the empty set."""
    reference = MATRIX_REF.match(expression)
    if reference:
        return from_matrix(matrix_of(job), reference.group(1), reference.group(2))
    reference = INPUT_REF.match(expression)
    if reference:
        key = reference.group(1)
        declared = declared_inputs(data).get(key) or {}
        found = passed_inputs(name, every).get(key, set())
        default = declared.get("default")
        if isinstance(default, str):
            found.add(default)
        return found
    # Anything else that builds a label, e.g. a ternary over two literals.
    return {q for q in QUOTED.findall(expression) if LOOKS_LIKE_A_LABEL.match(q)}


def runs_on_of(job: dict) -> list[str]:
    value = job.get("runs-on")
    if isinstance(value, str):
        return [value]
    if isinstance(value, list):
        return [v for v in value if isinstance(v, str)]
    if isinstance(value, dict):  # {group:, labels:}
        labels = value.get("labels")
        if isinstance(labels, str):
            return [labels]
        if isinstance(labels, list):
            return [v for v in labels if isinstance(v, str)]
    return []


def requested() -> tuple[dict[str, set[str]], list[str]]:
    """({label: where it is asked for}, [runs-on values nothing could resolve])."""
    every = workflows()
    labels: dict[str, set[str]] = {}
    unresolved: list[str] = []
    for name, data in every.items():
        for job_id, job in (data.get("jobs") or {}).items():
            if not isinstance(job, dict):
                continue
            values = runs_on_of(job)
            if not values and job.get("uses"):
                continue  # a reusable-workflow call: the called file declares its runners
            for value in values:
                expressions = EXPRESSION.findall(value)
                if not expressions:
                    labels.setdefault(value, set()).add(f"{name}:{job_id}")
                    continue
                found: set[str] = set()
                for expression in expressions:
                    found |= resolve(expression, job, data, name, every)
                if not found:
                    unresolved.append(f"{name}:{job_id}: {value}")
                for label in found:
                    labels.setdefault(label, set()).add(f"{name}:{job_id}")
    return labels, unresolved


class RunnerLabels(unittest.TestCase):
    def test_every_requested_runner_label_is_one_github_still_provides(self):
        labels, _ = requested()
        retired = {label: sorted(where) for label, where in labels.items()
                   if label not in ALLOWED}
        self.assertEqual(retired, {}, "\n".join(
            [""] + [f"  {label} asked for by {', '.join(where)}"
                    for label, where in sorted(retired.items())]
            + ["Check the available-images table in actions/runner-images before adding a",
               "label to ALLOWED; if the image is retired, change the job instead."]))

    def test_every_runs_on_resolves_to_a_literal(self):
        _, unresolved = requested()
        self.assertEqual(unresolved, [], "\n".join(
            [""] + [f"  {entry}" for entry in unresolved]
            + ["An unreadable runner source cannot be checked. Teach resolve() its shape."]))

    def test_the_allowed_list_stays_short(self):
        # It is maintained by hand against an external table; a long list is a stale list.
        self.assertLessEqual(len(ALLOWED), 12, sorted(ALLOWED))

    def test_the_reader_sees_labels_outside_runs_on(self):
        # The bug this test exists for was in a matrix row, not in `runs-on`.
        labels, _ = requested()
        rows = {label for label, where in labels.items()
                if any(w.startswith("build-matrix.yml") for w in where)}
        self.assertTrue(rows, "no label read from build-matrix.yml's matrix rows")
        self.assertIn("windows-latest", rows, sorted(rows))

    def test_the_reader_sees_a_reusable_workflow_input(self):
        labels, _ = requested()
        self.assertIn("lws-cth.yml:harness", labels.get("ubuntu-latest", set()),
                      "the declared default of inputs.runner was not read")

    def test_the_reader_sees_a_nested_matrix_field(self):
        labels, _ = requested()
        self.assertIn("publish.yml:pypi-build", labels.get("macos-15-intel", set()),
                      "matrix.platform.runner was not read")


if __name__ == "__main__":
    unittest.main(verbosity=2)
