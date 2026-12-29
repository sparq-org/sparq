#!/usr/bin/env bash
# Only merge-clean.sh should call this final check. Nothing is trusted from a drain.
# 0 merged, 3 stale, 4 checking, 5 waiting on main, 1 refused or unreadable.
exec python3 "$(dirname "$0")/merge_now.py" "$@"
