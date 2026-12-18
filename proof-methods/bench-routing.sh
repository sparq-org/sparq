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
    rm -f -- "$drivers/measure_routing_native" "$drivers/measure_routing" "$drivers/rows" "$drivers/all"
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
prover=${EXACT_PROVER:-portable}
# Pass the normalized choice explicitly, including for an exported override.
unset EXACT_PROVER
case $prover in
  portable) answers_flags=() ;;
  arkworks) answers_flags=(--no-default-features) ;;
  *) fail "EXACT_PROVER must be portable or arkworks" ;;
esac
REPS=$((10#$REPS))
CIRCUIT_REPS=$((10#$CIRCUIT_REPS))
export REPS CIRCUIT_REPS
ROOT=$(cd "$(dirname "$0")/.." && pwd) || fail locate-repository
MANIFEST=$ROOT/proof-methods/Cargo.toml
CHECK=$ROOT/proof-methods/check_routing.py
LOG=$(mktemp "${TMPDIR:-/tmp}/sparq-bench-routing.XXXXXX") || fail create-log

# The ID is a compile-time input to both examples. A different checkout
# can replace Cargo's output even before this run takes its first hash.
build_id=$(python3 -c 'import secrets; print(secrets.token_hex(16))') || fail build-id
build() {
  local package=$1 directory=$2 example=$3
  shift 3
  SPARQ_ROUTING_BUILD_ID="$build_id" cargo build --locked --release \
    --manifest-path "$MANIFEST" --message-format=json-render-diagnostics \
    -p "$package" --example "$example" "$@" \
    | python3 "$CHECK" artifact "$directory" "$example"
}

hash=(sha256sum)
if ! command -v sha256sum >/dev/null; then hash=(shasum -a 256); fi
pin() {
  local source=$1 name=$2 digest
  digest=$("${hash[@]}" <"$source") || return 1
  cp "$source" "$drivers/$name" || return 1
  printf '%s' "$digest"
}
check_driver() {
  local source=$1 name=$2 expected=$3 path actual
  for path in "$drivers/$name" "$source"; do
    actual=$("${hash[@]}" <"$path") || return 1
    if [[ $actual != "$expected" ]]; then
      echo "Routing driver changed during the run: $path" >&2
      return 1
    fi
  done
}

tee_path=$(build sparq-vcq-tee tee measure_routing_native 2>>"$LOG") || fail build-tee
drivers=$(mktemp -d "$(dirname "$tee_path")/.routing.XXXXXX") || fail stage-drivers
tee_hash=$(pin "$tee_path" measure_routing_native 2>>"$LOG") || fail stage-tee
answers_path=$(build sparq-zk-answers answers measure_routing "${answers_flags[@]}" 2>>"$LOG") || fail build-answers
answers_hash=$(pin "$answers_path" measure_routing 2>>"$LOG") || fail stage-answers

run() {
  local step=$1
  shift
  if [[ $step == tee-native ]]; then
    check_driver "$tee_path" measure_routing_native "$tee_hash" 2>>"$LOG" || fail "$step"
  else
    check_driver "$answers_path" measure_routing "$answers_hash" 2>>"$LOG" || fail "$step"
  fi
  # Only publish complete steps, including when a driver fails after a result.
  SPARQ_ROUTING_FRAMED=1 "$@" 2>>"$LOG" | python3 "$CHECK" "$step" "$prover" "$build_id" \
    >"$drivers/rows" 2>>"$LOG" || fail "$step"
  tee -a "$drivers/all" <"$drivers/rows" || fail "$step"
}

run tee-native "$drivers/measure_routing_native" "$REPS"
run disclosure-zkrdf "$drivers/measure_routing" "$REPS" full,ecdsa-sd,bbs,zkrdf
run exact-g16 env EXACT_PROVER="$prover" "$drivers/measure_routing" "$REPS" exact-g16
if [ "${SKIP_CIRCUIT:-0}" != 1 ]; then
  { nargo --version && bb --version; } >>"$LOG" 2>&1 || fail circuit-tools
  run circuit "$drivers/measure_routing" "$REPS" circuit "$CIRCUIT_REPS"
fi

summary=$(python3 "$CHECK" done <"$drivers/all" 2>>"$LOG") || fail summary
rm -f "$LOG"
done_line "$summary"
