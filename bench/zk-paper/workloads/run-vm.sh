#!/usr/bin/env bash
# Measures the built workloads (bench/zk-paper/workloads/built/<family>/) with
# the measure_workload driver, one part per VM. Prints only the driver's
# SPARQ-BENCH-RESULT lines and one final SPARQ-BENCH-DONE line.
#
# usage: run-vm.sh PART REPS CIRCUIT_REPS
#   fast     every method's protocol layer (full, ecdsa-sd, bbs, zkrdf,
#            zkvm-replay), the engine layer (full-reeval, zkvm-eval,
#            tee-relation), circuit admission, then exact Groth16 proving
#   circuit  the small-scale build (built-small/<family>-small, SCALE=small:
#            no fill, a probe's case holds only the statements its predicates
#            name): every method but exact once, then Noir circuit proving
#            (compile, prove, verify) of every admitted query, credential
#            catalogue first. The circuit's largest row bucket (32 rows per
#            table) refuses most queries of the common envelope.
set -uo pipefail
PART=${1:?part}
REPS=${2:-5}
CIRCUIT_REPS=${3:-3}
ROOT=$(git rev-parse --show-toplevel)
BUILT=$ROOT/bench/zk-paper/workloads/built
LOG=/root/bench-features-build.log
FAMILIES=(credentials watdiv lubm bsbm sp2b)

done_line() { printf 'SPARQ-BENCH-DONE {"status":"%s","step":"%s","log":"%s"}\n' "$1" "$2" "$LOG"; }

(cd "$ROOT/proof-methods" && cargo build --release --locked -p sparq-zk-answers --example measure_workload) \
  > "$LOG" 2>&1 || { done_line error build; exit 0; }
BIN=$ROOT/proof-methods/target/release/examples/measure_workload

run() { # run FAMILY REPS METHODS [ENV...]
  local fam=$1 reps=$2 methods=$3; shift 3
  env "$@" "$BIN" "$BUILT/$fam" "$reps" "$methods" 2>> /root/bench-features-driver.log \
    | grep --line-buffered '^SPARQ-BENCH-RESULT '
}

case $PART in
  fast)
    for fam in "${FAMILIES[@]}"; do
      run "$fam" "$REPS" full,ecdsa-sd,bbs,zkrdf,zkvm-replay,full-reeval,zkvm-eval,tee-relation,circuit CIRCUIT_PROVE=0
    done
    for fam in "${FAMILIES[@]}"; do
      run "$fam" "$CIRCUIT_REPS" exact-g16
    done ;;
  circuit)
    for fam in "${FAMILIES[@]}"; do
      BUILT=$ROOT/bench/zk-paper/workloads/built-small run "$fam-small" "$REPS" full,ecdsa-sd,bbs,zkrdf,zkvm-replay,full-reeval,zkvm-eval,tee-relation CIRCUIT_PROVE=0
    done
    for fam in "${FAMILIES[@]}"; do
      BUILT=$ROOT/bench/zk-paper/workloads/built-small run "$fam-small" "$CIRCUIT_REPS" circuit CIRCUIT_PROVE=1
    done ;;
  *) done_line error part; exit 0 ;;
esac
done_line ok "$PART"
