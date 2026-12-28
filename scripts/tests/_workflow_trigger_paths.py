"""The workflow trigger reader, plus the globs a path classifier implies.

`trigger_paths` moved to scripts/lib/workflow_triggers.py when scripts/main_health.py
started reading the same filters; it is re-exported here so the classifier suites keep
importing it from one place.
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from lib.workflow_triggers import trigger_paths  # noqa: E402,F401


def classifier_globs(prefixes, files) -> list[str]:
    """Filter globs selecting the paths `startswith(prefixes) or in files` selects."""
    return [p + ("**" if p.endswith("/") else "*") for p in prefixes] + sorted(files)
