#!/usr/bin/env bash
# Fetches the W3C test suite for XPath and XQuery (github.com/w3c/qt3tests) at a pinned
# commit into the gitignored tests/w3c/ directory. Test data is never committed to this
# repo. Run it before `cargo test -p sparq-conformance --test xpath_suite`.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib/fetch-retry.sh
. "$ROOT/scripts/lib/fetch-retry.sh"

# master, 2026-05-14. The list of deliberate differences belongs to this commit:
# crates/sparq-conformance/tests/xpath_suite/differences.txt.
PIN="201a6e466940cdfc727f4babfedcde5332b9f578"

DEST="$ROOT/tests/w3c/qt3tests"

retry_git_clone_pinned "https://github.com/w3c/qt3tests" "$DEST" "$PIN"
echo "qt3tests pinned at $PIN."
