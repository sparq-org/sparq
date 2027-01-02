#!/usr/bin/env bash
# Gate counts for the zk/compose circuit family (bb gates is ground truth,
# noir-optimisation SKILL §). Compiles every member and emits the
# `circuit_size` ultra_honk gate count as JSON. The first run fetches the Poseidon
# dependency from GitHub.
#
# The member list is read from the regression-gate snapshot
# (crates/sparq-zk-compose/tests/gate_count_snapshot.json) — the SAME source the
# in-crate gate_count_regression test baselines against — so this bench JSON
# always covers exactly the regression-gated set and the two can never drift.
#
# Usage:  python3 bench/zk-compose/scripts/gate_files.py --measure
#
# That runs this script, takes the counts into the snapshot and rebuilds every file that
# comes from it. This script alone only prints the counts:
#   bench/zk-compose/scripts/gate_counts.sh > /tmp/gate_counts.json
set -euo pipefail

COMPOSE_DIR="$(cd "$(dirname "$0")/../../../zk/compose" && pwd)"
SNAPSHOT_JSON="$(cd "$(dirname "$0")/../../../crates/sparq-zk-compose/tests" && pwd)/gate_count_snapshot.json"

# Drive the member set from the regression-gate snapshot's `members` keys (sorted
# for a stable diff), so re-baselining can never silently skip a gated member.
mapfile -t MEMBERS < <(python3 -c \
  "import json,sys; print('\n'.join(sorted(json.load(open(sys.argv[1]))['members'])))" \
  "$SNAPSHOT_JSON")

cd "$COMPOSE_DIR"
nargo compile --workspace >/dev/null 2>&1

# One count per processor at a time. A failed count leaves an empty file, which stops the
# script below.
COUNTS="$(mktemp -d)"
trap 'rm -rf "$COUNTS"' EXIT
export COUNTS
printf '%s\n' "${MEMBERS[@]}" | xargs -P "$(nproc)" -I{} \
  sh -c 'bb gates -s ultra_honk -b "target/{}.json" >"$COUNTS/{}" 2>/dev/null || true'

printf '{\n'
printf '  "timestamp": "%s",\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
printf '  "tool": "bb gates -s ultra_honk",\n'
printf '  "bb_version": "%s",\n' "$(bb --version 2>/dev/null | head -1)"
printf '  "nargo_version": "%s",\n' "$(nargo --version 2>/dev/null | grep -o 'nargo version = .*' | head -1)"
printf '  "benchmarks": {\n'
last=$(( ${#MEMBERS[@]} - 1 ))
for i in "${!MEMBERS[@]}"; do
  pkg="${MEMBERS[$i]}"
  size=$(python3 -c "import sys,json; print(json.load(sys.stdin)['functions'][0]['circuit_size'])" \
    <"$COUNTS/$pkg")
  comma=","; [ "$i" -eq "$last" ] && comma=""
  printf '    "%s": { "circuit_size": %s }%s\n' "$pkg" "$size" "$comma"
done
printf '  }\n'
printf '}\n'
