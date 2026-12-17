#!/usr/bin/env bash
# Builds and runs the routing-set drivers: the TEE attestation method run
# natively (tee example measure_routing_native), full disclosure, selective
# disclosure (ecdsa-sd-2023, bbs-2023), zkRDF, exact-g16 and the circuit method
# (answers example measure_routing), over the licence fixtures in
# disclosed/src/fixtures/licence.rs.
#
# usage: proof-methods/bench-routing.sh [reps] [circuit-reps] > routing.jsonl
#
# Stdout carries only `SPARQ-BENCH-RESULT <json>` lines, then one
# `SPARQ-BENCH-DONE <json>` line, as bench-methods.sh. The circuit needs the
# pinned nargo and bb on PATH (SKIP_CIRCUIT=1 leaves it out) and reads
# SPARQ_CRS, CIRCUIT_QUADS and CIRCUIT_ROWS (see the driver's header).
#
# Environment: REPS (default 21), CIRCUIT_REPS (default 5); the arguments
# win. EXACT_PROVER selects portable (default) or arkworks.
# SPARQ_BENCH_LABEL, CARGO_TARGET_DIR as in bench-methods.sh.
set -uo pipefail

LOG=
finished=
done_line() {
  finished=1
  printf 'SPARQ-BENCH-DONE %s\n' "$1"
}
fail() {
  done_line "{\"status\":\"error\",\"step\":\"$1\",\"log\":\"$LOG\"}"
  exit 1
}
trap '[ -n "$finished" ] || fail unexpected-exit' EXIT

positive() {
  case $1 in
    '' | *[!0-9]*) return 1 ;;
  esac
  [ "$((10#$1))" -gt 0 ]
}
REPS=${1:-${REPS:-21}}
CIRCUIT_REPS=${2:-${CIRCUIT_REPS:-5}}
positive "$REPS" || fail "reps must be a positive integer"
positive "$CIRCUIT_REPS" || fail "circuit reps must be a positive integer"
EXACT_PROVER=${EXACT_PROVER:-portable}
case $EXACT_PROVER in
  portable) answers_flags=() ;;
  arkworks) answers_flags=(--no-default-features) ;;
  *) fail "EXACT_PROVER must be portable or arkworks" ;;
esac
REPS=$((10#$REPS))
CIRCUIT_REPS=$((10#$CIRCUIT_REPS))
export REPS CIRCUIT_REPS
ROOT=$(cd "$(dirname "$0")/.." && pwd) || fail locate-repository
MANIFEST=$ROOT/proof-methods/Cargo.toml
TARGET=${CARGO_TARGET_DIR:-$ROOT/proof-methods/target}
LOG=$(mktemp "${TMPDIR:-/tmp}/sparq-bench-routing.XXXXXX") || fail create-log

cargo build --locked --release --manifest-path "$MANIFEST" \
  -p sparq-vcq-tee --example measure_routing_native >>"$LOG" 2>&1 \
  || fail build-tee
cargo build --locked --release --manifest-path "$MANIFEST" \
  -p sparq-zk-answers "${answers_flags[@]}" --example measure_routing >>"$LOG" 2>&1 \
  || fail build-answers

run() {
  local step=$1
  shift
  "$@" 2>>"$LOG" | grep --line-buffered '^SPARQ-BENCH-RESULT '
  local status=("${PIPESTATUS[@]}")
  if [ "${status[0]}" -ne 0 ] || [ "${status[1]}" -ne 0 ]; then
    fail "$step"
  fi
}

run tee-native "$TARGET/release/examples/measure_routing_native" "$REPS"
run disclosure-zkrdf "$TARGET/release/examples/measure_routing" "$REPS" full,ecdsa-sd,bbs,zkrdf
run exact-g16 env EXACT_PROVER="$EXACT_PROVER" "$TARGET/release/examples/measure_routing" "$REPS" exact-g16
if [ "${SKIP_CIRCUIT:-0}" != 1 ]; then
  { nargo --version && bb --version; } >>"$LOG" 2>&1 || fail circuit-tools
  run circuit "$TARGET/release/examples/measure_routing" "$REPS" circuit "$CIRCUIT_REPS"
fi

rm -f "$LOG"
done_line "{\"status\":\"ok\",\"reps\":$REPS,\"circuit_reps\":$CIRCUIT_REPS}"
