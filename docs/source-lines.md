# Keeping source files small

The required ci-fast job checks the committed Rust, TypeScript and Python files
a change introduces or edits. This includes tests, generated code, declarations,
TSX, module variants and Python stubs. The suffixes are listed in
[scripts/source_lines.py](../scripts/source_lines.py).

Keep new files to **1,499 lines or fewer**. An existing file with at least 1,500
lines may hold steady or shrink. Once it shrinks on main, that smaller size is
the next ceiling until it falls under the limit. At that point the ordinary
1,499-line ceiling applies. If a change would exceed the ceiling, move a
coherent helper, test fixture or group of types into its own small module.
For generated code, split the generator's output into modules.

The base is the first parent of the tested PR merge, including refreshed merges.
For a merge group it is the event's base commit, covering the whole batch.
Git-detected renames between covered paths retain the old count at 50% similarity
or higher. A rewrite that Git sees as a new path, a copy, or a move from an
uncovered extension starts fresh. Deleted files need no check. The guard reads
regular UTF-8 Git blobs directly. NUL bytes, invalid UTF-8 and links fail.
CRLF, LF and CR each terminate one line. A final unterminated line counts too.

To compare committed trees locally, use the exact base of the integration
you want to test. Run from the repository root.

```sh
python3 scripts/source_lines.py --base origin/main
python3 scripts/tests/test_source_lines.py
```

The [January 2 inventory](../scripts/source-lines-baseline.json) records the files
at or over the limit on the listed main commit. It provides a starting point for
planning splits. CI always uses the live base. Editing the inventory grants no
allowance. Reproduce the inventory with the recorded commit available locally.

```sh
python3 scripts/source_lines.py --snapshot 5b17ccc9bee6ae74343fe5654d85957f0c8ba202 | diff - scripts/source-lines-baseline.json
```
