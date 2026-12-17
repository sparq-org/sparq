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
# win. EXACT_PROVER selects portable (default) or arkworks. Requires Python 3
# and sha256sum or shasum. Use a separate target directory per checkout.
# SPARQ_BENCH_LABEL, CARGO_TARGET_DIR as in bench-methods.sh.
set -uo pipefail

LOG=
drivers=
finished=
done_line() {
  finished=1
  printf 'SPARQ-BENCH-DONE %s\n' "$1"
}
fail() {
  done_line "{\"status\":\"error\",\"step\":\"$1\",\"log\":\"$LOG\"}"
  exit 1
}
cleanup() {
  if [ -n "$drivers" ]; then
    rm -f -- "$drivers/measure_routing_native" "$drivers/measure_routing"
    rmdir -- "$drivers"
  fi
  [ -n "$finished" ] || fail unexpected-exit
}
trap cleanup EXIT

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

# Cargo replaces the unversioned example paths on subsequent builds. Run
# private copies, and reject changes to either path between measurements.
examples=$TARGET/release/examples
hash=(sha256sum)
if ! command -v sha256sum >/dev/null; then hash=(shasum -a 256); fi
pin() {
  local name=$1 digest
  digest=$("${hash[@]}" <"$examples/$name") || return 1
  cp "$examples/$name" "$drivers/$name" || return 1
  printf '%s' "$digest"
}
check_driver() {
  local name=$1 expected=$2 path actual
  for path in "$drivers/$name" "$examples/$name"; do
    actual=$("${hash[@]}" <"$path") || return 1
    if [[ $actual != "$expected" ]]; then
      echo "Routing driver changed during the run: $path" >&2
      return 1
    fi
  done
}

cargo build --locked --release --manifest-path "$MANIFEST" \
  -p sparq-vcq-tee --example measure_routing_native >>"$LOG" 2>&1 \
  || fail build-tee
drivers=$(mktemp -d "$examples/.routing.XXXXXX") || fail stage-drivers
tee_hash=$(pin measure_routing_native 2>>"$LOG") || fail stage-tee
cargo build --locked --release --manifest-path "$MANIFEST" \
  -p sparq-zk-answers "${answers_flags[@]}" --example measure_routing >>"$LOG" 2>&1 \
  || fail build-answers
answers_hash=$(pin measure_routing 2>>"$LOG") || fail stage-answers

# Check the stream independently of the driver's own environment check.
# Forward the original bytes so measurements retain their full precision.
results() {
  python3 -u -c '
import json, sys
step, expected = sys.argv[1:]
prefix = b"SPARQ-BENCH-RESULT "
seen = False
for line in sys.stdin.buffer:
    if not line.startswith(prefix):
        continue
    row = json.loads(line[len(prefix):])
    if row["method_name"].startswith("exact-g16") != (step == "exact-g16"):
        sys.exit("Unexpected routing method")
    if step == "exact-g16":
        if row.get("prover") != expected:
            sys.exit("Missing or unexpected exact prover")
        if "draft" in row or (row["api"] == "answers" and row["admitted"]):
            if row.get("draft", {}).get("prover") != expected:
                sys.exit("Missing or unexpected exact draft prover")
    sys.stdout.buffer.write(line)
    seen = True
if not seen:
    sys.exit("No routing results")
' "$1" "$EXACT_PROVER"
}

run() {
  local step=$1
  shift
  if [[ $step == tee-native ]]; then
    check_driver measure_routing_native "$tee_hash" 2>>"$LOG" || fail "$step"
  else
    check_driver measure_routing "$answers_hash" 2>>"$LOG" || fail "$step"
  fi
  "$@" 2>>"$LOG" | results "$step" 2>>"$LOG"
  local status=("${PIPESTATUS[@]}")
  if [ "${status[0]}" -ne 0 ] || [ "${status[1]}" -ne 0 ]; then
    fail "$step"
  fi
}

run tee-native "$drivers/measure_routing_native" "$REPS"
run disclosure-zkrdf "$drivers/measure_routing" "$REPS" full,ecdsa-sd,bbs,zkrdf
run exact-g16 env EXACT_PROVER="$EXACT_PROVER" "$drivers/measure_routing" "$REPS" exact-g16
if [ "${SKIP_CIRCUIT:-0}" != 1 ]; then
  { nargo --version && bb --version; } >>"$LOG" 2>&1 || fail circuit-tools
  run circuit "$drivers/measure_routing" "$REPS" circuit "$CIRCUIT_REPS"
fi

rm -f "$LOG"
done_line "{\"status\":\"ok\",\"reps\":$REPS,\"circuit_reps\":$CIRCUIT_REPS}"
