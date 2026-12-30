#!/usr/bin/env bash
# The answers adapter and its nested exact draft must report the backend they
# were compiled with, and refuse to run when asked for the other one.
#
#   EXPECTED=portable|arkworks scripts/tests/test_exact_routing.sh [cargo feature flags]
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
: "${EXPECTED:?set EXPECTED to portable or arkworks}"
export EXPECTED ROUTING_QUERIES="${ROUTING_QUERIES:-age}"
driver=(cargo run --locked --release --manifest-path proof-methods/Cargo.toml
  -p sparq-zk-answers "$@" --example measure_routing -- 1 exact-g16)
SKIP_CIRCUIT=1 EXACT_PROVER="$EXPECTED" proof-methods/bench-routing.sh 1 \
  | sed -n 's/^SPARQ-BENCH-RESULT //p' \
  | jq -se 'map(select(.query == "age" and .method_name == "exact-g16"))
      | length == 1 and (.[0] | .admitted and .prover == env.EXPECTED
          and .draft.prover == env.EXPECTED and .result.Ask == true and .draft.result == .result)'
log=$(mktemp)
trap 'rm -f "$log"' EXIT
other=portable
if [[ $EXPECTED == portable ]]; then other=arkworks; fi
if EXACT_PROVER="$other" "${driver[@]}" > "$log" 2>&1; then
  echo "Accepted an executable with the wrong backend" >&2
  exit 1
fi
grep -F "EXACT_PROVER does not match the running executable ($EXPECTED)" "$log"
if grep -q '^SPARQ-BENCH-RESULT ' "$log"; then exit 1; fi
