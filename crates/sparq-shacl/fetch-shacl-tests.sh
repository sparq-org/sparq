#!/usr/bin/env bash
# Fetches the W3C SHACL test suite (w3c/data-shapes) at a pinned commit into
# crates/sparq-shacl/tests/shacl/ (gitignored). The `w3c_core` integration test
# skips itself when the suite is absent, so this is opt-in.
set -euo pipefail

# SHACL Core, SPARQL, node expressions and inference rules.
PIN=f59986dc7a6ce02fa4d22ada8749f74a622316b5
# SHACL_TESTS_PIN overrides the pin for one run (earl-report.sh uses it to report
# against the current suite). The SHACL ratchets are calibrated at PIN.
PIN="${SHACL_TESTS_PIN:-$PIN}"
# SPARQL-RL has an independent language revision and ratchets.
SRL_PIN=04ecbb4a5b930f4fa9df6c399ac5c98ccec672c9

dir="$(cd "$(dirname "$0")" && pwd)/tests/shacl"

fetch_suite() {
  local repo="$1" pin="$2"
  if [ ! -d "$repo/.git" ]; then
    mkdir -p "$dir"
    git clone --no-checkout https://github.com/w3c/data-shapes "$repo"
  elif [ -f "$repo/shacl12-test-suite/tests/manifest.ttl" ] &&
       [ "$(git -C "$repo" rev-parse HEAD)" = "$pin" ]; then
    echo "SHACL test suite already present: $repo @ $pin"
    return
  fi
  if ! git -C "$repo" cat-file -e "$pin^{commit}" 2>/dev/null; then
    git -C "$repo" fetch origin "$pin"
  fi
  git -C "$repo" checkout --detach "$pin"
  echo "SHACL test suite ready: $repo @ $pin"
}

fetch_suite "$dir/data-shapes" "$PIN"
fetch_suite "$dir/data-shapes-sparql-rl" "$SRL_PIN"
