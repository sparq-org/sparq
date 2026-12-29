#!/usr/bin/env bash
# Fetches the W3C SHACL test suite (w3c/data-shapes) at a pinned commit into
# crates/sparq-shacl/tests/shacl/ (gitignored). The `w3c_core` integration test
# skips itself when the suite is absent, so this is opt-in.
set -euo pipefail

# Every SHACL, node-expression, inference-rule and SPARQL-RL ratchet is calibrated at
# PIN. SHACL_TESTS_PIN overrides it for one run (earl-report.sh uses it to report
# against the current suite).
PIN=81ce3541fe862689146945a6b65abb50f60f2b00
pin="${SHACL_TESTS_PIN:-$PIN}"

dir="$(cd "$(dirname "$0")" && pwd)/tests/shacl"

repo="$dir/data-shapes"
if [ ! -d "$repo/.git" ]; then
  mkdir -p "$dir"
  git clone --no-checkout https://github.com/w3c/data-shapes "$repo"
elif [ -f "$repo/shacl12-test-suite/tests/manifest.ttl" ] &&
     [ "$(git -C "$repo" rev-parse HEAD)" = "$pin" ]; then
  echo "SHACL test suite already present: $repo @ $pin"
  exit 0
fi
if ! git -C "$repo" cat-file -e "$pin^{commit}" 2>/dev/null; then
  git -C "$repo" fetch origin "$pin"
fi
git -C "$repo" checkout --detach "$pin"
echo "SHACL test suite ready: $repo @ $pin"
