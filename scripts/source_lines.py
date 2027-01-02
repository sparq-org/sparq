"""Check changed source blobs against the tested base. See docs/source-lines.md."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

import side_checks

LIMIT = 1500
SUFFIXES = (b".rs", b".ts", b".tsx", b".mts", b".cts", b".py", b".pyi", b".pyw")


def git(*args):
    return subprocess.check_output(["git", *args])


def base_commit():
    event = os.environ.get("GITHUB_EVENT_NAME")
    if event == "pull_request":
        return side_checks.pull_request_base(Path.cwd())
    if event == "merge_group":
        base = os.environ.get("GROUP_BASE", "")
        if (re.fullmatch("[0-9a-f]{40}", base)
                and git("rev-parse", "HEAD").decode().strip() == os.environ.get("GITHUB_SHA")):
            return base
    raise ValueError("expected a PR merge or merge group with its base and head; locally use --base")


def count(data):
    if b"\0" in data:
        raise ValueError("binary source (NUL)")
    try:
        data.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ValueError("source is not UTF-8") from exc
    # CRLF counts once. Include a final unterminated line and lone CR separators.
    return len(data.splitlines())


def counts(oids):
    """Read each required Git object once, independent of checkout line endings."""
    oids = sorted(set(oids))
    if not oids:
        return {}
    raw = subprocess.check_output(["git", "cat-file", "--batch"], input=b"\n".join(oids) + b"\n")
    result = {}
    offset = 0
    for oid in oids:
        end = raw.index(b"\n", offset)
        actual, kind, size = raw[offset:end].split()
        offset = end + 1
        end = offset + int(size)
        if actual != oid or kind != b"blob" or raw[end:end + 1] != b"\n":
            raise ValueError("incomplete Git blob")
        try:
            result[oid] = count(raw[offset:end])
        except ValueError as exc:
            result[oid] = str(exc)
        offset = end + 1
    return result


def snapshot(ref):
    commit = git("rev-parse", "--verify", ref + "^{commit}").decode().strip()
    files = {}
    for record in git("ls-tree", "-rz", commit).split(b"\0")[:-1]:
        meta, path = record.split(b"\t", 1)
        if path.lower().endswith(SUFFIXES):
            files[os.fsdecode(path)] = meta.split()[2]
    sizes = counts(files.values())
    return {"commit": commit, "files": {p: sizes[o] for p, o in sorted(files.items())
                                        if sizes[o] >= LIMIT}}


def changes(base):
    # Only a deleted source can transfer its ceiling. Copies remain additions.
    raw = git("diff", "--raw", "-z", "--no-abbrev", "--find-renames=50%", base, "HEAD", "--")
    fields = iter(raw.split(b"\0"))
    for header in fields:
        if not header:
            break
        old_mode, mode, old, new, status = header.split()
        source = next(fields)
        path = next(fields) if status.startswith(b"R") else source
        if status == b"D" or not path.lower().endswith(SUFFIXES):
            continue
        existing = old_mode.startswith(b":100") and source.lower().endswith(SUFFIXES)
        yield os.fsdecode(path), old if existing else None, new if mode.startswith(b"100") else None


def check(base):
    rows = list(changes(base))
    sizes = counts(oid for _, old, new in rows for oid in (old, new) if oid)
    errors = []
    for path, old, new in rows:
        before = sizes.get(old, 0)
        after = sizes.get(new, "expected a regular source file")
        ceiling = max(LIMIT - 1, before if isinstance(before, int) else 0)
        if not isinstance(after, int):
            errors.append(f"{path!r}: {after}. Supply regular UTF-8 text under {LIMIT} lines.")
        elif after > ceiling:
            errors.append(f"{path!r}: {before} -> {after} lines, maximum {ceiling}. "
                          f"Extract helpers or tests into modules under {LIMIT} lines.")
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    options = parser.add_mutually_exclusive_group()
    options.add_argument("--base", help="compare this exact commit to HEAD")
    options.add_argument("--snapshot", help="print the inventory at a commit")
    args = parser.parse_args()
    if args.snapshot:
        print(json.dumps(snapshot(args.snapshot), indent=2))
        return 0
    errors = check(args.base or base_commit())
    for error in errors:
        print(error, file=sys.stderr)
    return int(bool(errors))


if __name__ == "__main__":
    sys.exit(main())
