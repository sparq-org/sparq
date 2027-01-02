#!/usr/bin/env bash
# What one request to the Solid server costs as the number of users and documents grows.
#   run.sh --smoke    two tiny servers, and the check that single requests cost the same in both
#   run.sh [options]  the full grid, or your own: --pods 10,100 --documents 300,1000 --requests 60
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$here/../.."
results="${SOLID_SCALE_RESULTS_DIR:-$here/results}"
mkdir -p "$results"
out="$results/solid-scale-$(date -u +%Y%m%dT%H%M%SZ).json"

profile=release-fast
options=("$@")
if [ "${1:-}" = "--smoke" ]; then
  profile=dev
  options=(--pods 6,12 --documents 210 --requests 4)
elif [ "$#" -eq 0 ]; then
  options=(--pods 10,40,160 --documents 300,1200 --requests 60)
fi
cargo run --quiet --profile "$profile" -p sparq-lws-core --example scale_bench -- \
  --check --out "$out" "${options[@]}"
echo "results: $out"
