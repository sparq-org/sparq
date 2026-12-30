"""What starts a workflow on a pull request and on main, plus the globs a path classifier implies.

`trigger_paths` lives in scripts/lib/workflow_triggers.py, because
scripts/ci_exact_evaluator_paths.py reads it from inside a CI job and cannot import from
scripts/tests/; it is re-exported here so the classifier suites keep importing it from one
place. `suite_paths` is the same for main: the filters of ci/post-merge.toml.
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from lib.post_merge import suite_paths  # noqa: E402,F401
from lib.workflow_triggers import trigger_paths  # noqa: E402,F401


def classifier_globs(prefixes, files) -> list[str]:
    """Filter globs selecting the paths `startswith(prefixes) or in files` selects."""
    return [p + ("**" if p.endswith("/") else "*") for p in prefixes] + sorted(files)
