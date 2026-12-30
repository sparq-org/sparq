#!/usr/bin/env bash
# merge-clean.sh <PR> <reviewed-head-sha> <commit-title> [commit-message-file]
# Puts a sparq PR in the merge queue and merges whatever is ready, oldest first. Call it from a
# clone of sparq-org/sparq as soon as the review of that exact head is clean, even while checks
# run, and again when they finish. Exit code 0 means this PR is merged.
# Wait for ci-fast and the newest docs-quality run on that head, if present.
# A skipped docs run is fine. Fix a failure, timeout or final cancellation.
# Use SIDE_CHECK_OK="<reason>" only for the same fault on main unrelated to this PR.
# The reason stays with this head. FIXES_MAIN=1 skips only the wait for docs.
#   merge_queue.py list        who is waiting, and for what
#   merge_queue.py dependabot  which Dependabot PRs would join by themselves, changing nothing
#   merge_queue.py leave <PR>  take a PR out
# Also: FIXES_MAIN=1 for the fix of a broken main, BUILT_WITH=<main sha> when you built and tested
# the affected crates with that main yourself.
exec python3 "$(dirname "$0")/merge_queue.py" add "$@"
