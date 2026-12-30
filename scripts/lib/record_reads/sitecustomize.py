"""Python imports this at start-up when scripts/side_checks.py runs a check.

It writes the repository files that the check opens to a file, so that the `# needs:` of the
check can be compared with what it really reads.
"""
import os
import sys


def _record(root: str, target: str) -> None:
    out = os.open(target, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
    seen = set()

    def hook(event: str, args: tuple) -> None:
        if event != "open" or not isinstance(args[0], (str, bytes, os.PathLike)):
            return
        try:
            path = os.path.abspath(os.fsdecode(args[0]))
            if path.startswith(root) and path not in seen:
                seen.add(path)
                os.write(out, os.fsencode(path[len(root):]) + b"\0")
        except OSError:  # a working directory that is gone
            pass

    sys.addaudithook(hook)


if "SIDE_CHECKS_READS" in os.environ:
    _record(os.environ["SIDE_CHECKS_ROOT"] + os.sep, os.environ["SIDE_CHECKS_READS"])
