#!/usr/bin/env bash
# Only merge-clean.sh should call this final check. Nothing is trusted from a drain.
# 0 merged, 4 checking, 5 waiting on main, 1 refused or unreadable. Stale: 3 repeats ci-fast,
# 6 repeats docs-quality too, 7 repeats only docs-quality.
exec python3 "$(dirname "$0")/merge_now.py" "$@"
