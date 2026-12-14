#!/usr/bin/env bash
# Builds and runs the measurement drivers for disclosed re-evaluation, full
# disclosure, selective disclosure (ecdsa-sd-2023, bbs-2023) and zkRDF over
# Q1-Q5 (and their positive-ASK forms) for 1 and 4 credentials.
#
# usage: proof-methods/bench-methods.sh [reps] > methods.jsonl
#
# Stdout carries only `SPARQ-BENCH-RESULT <json>` lines, one per (method,
# query, credentials), then one `SPARQ-BENCH-DONE <json>` line whose status is
# "ok" or "error" (with the failed step and the log path). Build and driver
# diagnostics go to a log file. Grep the markers from a serial console.
#
# Environment: REPS (default 21; the first argument wins), SPARQ_BENCH_LABEL
# (copied into every result as `label`), CARGO_TARGET_DIR (default
# proof-methods/target).
#
# No `set -e`: every step's status is checked explicitly so that a failure
# names its step, and the EXIT trap prints an error trailer for any other exit.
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

REPS=${1:-${REPS:-21}}
case $REPS in
  '' | *[!0-9]*) fail "reps must be a positive integer" ;;
esac
# Base 10, so that leading zeros neither read as octal nor reach the JSON.
REPS=$((10#$REPS))
[ "$REPS" -gt 0 ] || fail "reps must be a positive integer"
export REPS
ROOT=$(cd "$(dirname "$0")/.." && pwd) || fail locate-repository
MANIFEST=$ROOT/proof-methods/Cargo.toml
TARGET=${CARGO_TARGET_DIR:-$ROOT/proof-methods/target}
LOG=$(mktemp "${TMPDIR:-/tmp}/sparq-bench-methods.XXXXXX") || fail create-log

cargo build --locked --release --manifest-path "$MANIFEST" \
  -p sparq-vcq-disclosed --features fixtures --example measure >>"$LOG" 2>&1 \
  || fail build-disclosed
cargo build --locked --release --manifest-path "$MANIFEST" \
  -p sparq-zk-answers --example measure_answers >>"$LOG" 2>&1 \
  || fail build-answers

# Runs one driver and passes on only its result lines.
run() {
  local step=$1
  shift
  "$@" 2>>"$LOG" | grep --line-buffered '^SPARQ-BENCH-RESULT '
  local status=("${PIPESTATUS[@]}")
  if [ "${status[0]}" -ne 0 ] || [ "${status[1]}" -ne 0 ]; then
    fail "$step"
  fi
}

run disclosed "$TARGET/release/examples/measure" "$REPS"
run full-disclosure "$TARGET/release/examples/measure_answers" "$REPS" full
run selective-disclosure "$TARGET/release/examples/measure_answers" "$REPS" ecdsa-sd,bbs
run zkrdf "$TARGET/release/examples/measure_answers" "$REPS" zkrdf

rm -f "$LOG"
done_line "{\"status\":\"ok\",\"reps\":$REPS}"
