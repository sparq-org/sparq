"""Shared PyYAML import for the workflow-seam suites (#5820).

The workflow-wiring tests parse `.github/workflows/*.yml` with PyYAML. Without
it, a module-scope `import yaml` made the WHOLE file error on a bare local
checkout, so an author could not tell a missing dependency from a regression in
their own diff.

The skip is LOCAL-ONLY: under CI (`CI` or `GITHUB_ACTIONS` set, as GitHub
Actions always does) a missing PyYAML is still a hard ImportError, so a runner
without it can never make these gates silently vanish.
"""
from __future__ import annotations

import functools
import os
import sys
import unittest

_MSG = (
    "PyYAML is not installed — the workflow-seam tests were SKIPPED "
    "(local run only; CI treats this as a hard error). Install it with "
    "`python3 -m pip install pyyaml` to run them."
)


def running_in_ci(env: dict[str, str] | None = None) -> bool:
    env = os.environ if env is None else env
    return bool(env.get("CI") or env.get("GITHUB_ACTIONS"))


def yaml_or_local_skip(whole_file: bool = True):
    """Return the `yaml` module, or skip the calling test module (locally only).

    With `whole_file=False` (called from a `setUpClass`), skip only that class.
    """
    try:
        import yaml  # noqa: PLC0415
    except ImportError:
        if running_in_ci():
            raise
        caller = sys._getframe(1).f_globals.get("__name__")
        if whole_file and caller == "__main__":
            # Run directly (`python3 scripts/tests/test_x.py`): report and exit 0.
            print(f"SKIPPED: {_MSG}", file=sys.stderr)
            sys.exit(0)
        # Under unittest discovery or pytest, SkipTest raised at import time is
        # reported as a skipped module rather than an error.
        raise unittest.SkipTest(_MSG) from None
    if hasattr(yaml, "CSafeLoader"):
        # The same safe loader, in C. These suites parse every workflow over and over.
        yaml.safe_load = functools.partial(yaml.load, Loader=yaml.CSafeLoader)
    return yaml


def workflow_paths(directory):
    """Enumerate both workflow extensions, including new files in a local checkout."""
    return (p for p in sorted(directory.iterdir()) if p.suffix in (".yml", ".yaml"))


def workflow_loader(yaml):
    """Use SafeLoader, but refuse mappings where a later key hides an earlier one."""
    class UniqueKeysLoader(yaml.SafeLoader):
        def construct_mapping(self, node, deep=False):
            mapping = super().construct_mapping(node, deep=deep)
            if len(mapping) != len(node.value):
                raise yaml.constructor.ConstructorError(
                    None, None, "duplicate mapping key", node.start_mark
                )
            return mapping

    return UniqueKeysLoader
