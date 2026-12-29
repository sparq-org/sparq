#!/usr/bin/env bash
# merge-clean.sh <PR> <reviewed-head-sha> <commit-title> [commit-message-file]
# Puts a sparq PR in the merge queue and merges whatever is ready, oldest first. Call it from a
# clone of sparq-org/sparq as soon as the review of that exact head is clean, even while ci-fast
# still runs, and again when ci-fast ends. Exit code 0 means this PR is merged.
#   merge_queue.py list        who is waiting, and for what
#   merge_queue.py leave <PR>  take a PR out
# Also: FIXES_MAIN=1 for the fix of a broken main, BUILT_WITH=<main sha> when you built and tested
# the affected crates with that main yourself.
exec python3 "$(dirname "$0")/merge_queue.py" add "$@"
