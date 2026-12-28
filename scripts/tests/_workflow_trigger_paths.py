"""Read a workflow's `on.<event>.paths` list and the globs a path classifier implies.

Stdlib only: the zk path-classifier suites run without PyYAML.
"""

import re
from pathlib import Path


def trigger_paths(workflow: Path, event: str) -> list[str]:
    """Read every quoted path or fail if this small reader cannot parse the list."""
    lines = workflow.read_text().splitlines()
    start = lines.index(f"  {event}:") + 1
    globs, in_paths = [], False
    for number, line in enumerate(lines[start:], start + 1):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if re.match(r"^ {0,2}\S", line):  # next trigger or top-level key
            break
        if not in_paths:
            if line.startswith("    paths:"):
                if not re.fullmatch(r"    paths:(?:\s+#.*)?\s*", line):
                    raise ValueError(f"{workflow}:{number}: unsupported {event} paths list")
                in_paths = True
            continue
        if re.match(r"^    [\w-]+:", line):  # sibling event setting
            break
        item = re.fullmatch(r"""      - (?:'([^']+)'|"([^"\\]+)")(?:\s+#.*)?\s*""", line)
        if not item:
            raise ValueError(f"{workflow}:{number}: unsupported {event} path entry: {line!r}")
        globs.append(item[1] or item[2])
    return globs


def classifier_globs(prefixes, files) -> list[str]:
    """Filter globs selecting the paths `startswith(prefixes) or in files` selects."""
    return [p + ("**" if p.endswith("/") else "*") for p in prefixes] + sorted(files)
