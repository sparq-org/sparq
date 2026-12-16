#!/usr/bin/env bash
# Measures the built workloads with the measure_workload driver, one part per
# VM. Prints only the driver's SPARQ-BENCH-RESULT lines, one SPARQ-BENCH-STEP
# line per driver run (expected and written record counts, driver exit status)
# and one final SPARQ-BENCH-DONE line ("ok" only if every step wrote every
# record and exited 0).
#
# usage: run-vm.sh PART [REPS] [PROVER_REPS]
#   full   the full-scale build (built/<family>): every method's protocol
#          layer (full, ecdsa-sd, bbs, zkrdf, zkvm-replay), the engine layer
#          (full-reeval, zkvm-eval, tee-relation), circuit admission
#          (lowering only), then exact Groth16 proving.
#   small  the small-scale build (built-small/<family>-small): the same
#          methods and circuit admission on every family, then both provers
#          (exact Groth16 and Noir circuit proving) on the same cases: the
#          credential catalogue first, then exact on the other families, then
#          circuit proving on the other families until the VM's time cap.
#   se-FAM[-FAM...], sc-FAM[-FAM...], fe-FAM[-FAM...]
#          one shard of the provers on identical machines: small-scale exact
#          (se), small-scale circuit proving (sc) or full-scale exact (fe) on
#          the named families only (credentials, watdiv, lubm, bsbm, sp2b).
#
# REPS (default 5) timed repetitions for every method but the provers,
# PROVER_REPS (default 1) for exact and circuit proving; each after one
# untimed warm-up exchange.
set -uo pipefail
PART=${1:?part}
REPS=${2:-5}
PROVER_REPS=${3:-1}
ROOT=$(git rev-parse --show-toplevel)
WL=$ROOT/bench/zk-paper/workloads
LOG=/root/bench-features-build.log
FAMILIES=(credentials watdiv lubm bsbm sp2b)
FAST=full,ecdsa-sd,bbs,zkrdf,zkvm-replay,full-reeval,zkvm-eval,tee-relation,circuit
export SPARQ_BENCH_LABEL=${SPARQ_BENCH_LABEL:-bench-features-$PART-$(git -C "$ROOT" rev-parse --short=9 HEAD)}
STATUS=ok

done_line() { printf 'SPARQ-BENCH-DONE {"status":"%s","step":"%s","log":"%s"}\n' "$1" "$2" "$LOG"; }

(cd "$ROOT/proof-methods" && cargo build --release --locked -p sparq-zk-answers --example measure_workload) \
  > "$LOG" 2>&1 || { done_line error build; exit 0; }
BIN=$ROOT/proof-methods/target/release/examples/measure_workload

run() { # run DIR REPS METHODS [ENV...]
  local dir=$1 reps=$2 methods=$3; shift 3
  local queries methods_n expected written status tmp
  queries=$(($(wc -l < "$dir/manifest.tsv") - 1))
  local a; for a in "$@"; do case $a in QUERIES=?*) queries=$(tr ',' '\n' <<< "${a#QUERIES=}" | wc -l) ;; esac; done
  methods_n=$(tr ',' '\n' <<< "$methods" | wc -l)
  expected=$((queries * methods_n))
  tmp=$(mktemp)
  env "$@" "$BIN" "$dir" "$reps" "$methods" 2>> /root/bench-features-driver.log \
    | grep --line-buffered '^SPARQ-BENCH-RESULT ' | tee "$tmp"
  status=${PIPESTATUS[0]}
  written=$(wc -l < "$tmp")
  rm -f "$tmp"
  printf 'SPARQ-BENCH-STEP {"dir":"%s","methods":"%s","expected":%d,"written":%d,"exit":%d}\n' \
    "${dir#"$WL"/}" "$methods" "$expected" "$written" "$status"
  if [ "$written" -ne "$expected" ] || [ "$status" -ne 0 ]; then STATUS=partial; fi
}

case $PART in
  full)
    for fam in "${FAMILIES[@]}"; do run "$WL/built/$fam" "$REPS" "$FAST" CIRCUIT_PROVE=0; done
    for fam in "${FAMILIES[@]}"; do run "$WL/built/$fam" "$PROVER_REPS" exact-g16; done ;;
  small)
    S=$WL/built-small
    for fam in "${FAMILIES[@]}"; do run "$S/$fam-small" "$REPS" "$FAST" CIRCUIT_PROVE=0; done
    run "$S/credentials-small" "$PROVER_REPS" exact-g16
    run "$S/credentials-small" "$PROVER_REPS" circuit CIRCUIT_PROVE=1
    for fam in watdiv lubm bsbm sp2b; do run "$S/$fam-small" "$PROVER_REPS" exact-g16; done
    for fam in watdiv lubm sp2b bsbm; do run "$S/$fam-small" "$PROVER_REPS" circuit CIRCUIT_PROVE=1; done ;;
  se-*|sc-*|fe-*)
    IFS=- read -r -a SHARD <<< "${PART#*-}"
    for fam in "${SHARD[@]}"; do
      [ -f "$WL/built/$fam/manifest.tsv" ] || { done_line error "unknown family $fam"; exit 0; }
      case $PART in
        se-*) run "$WL/built-small/$fam-small" "$PROVER_REPS" exact-g16 ;;
        sc-*) # the probes first: a standard query's circuit can take half an hour
          d=$WL/built-small/$fam-small
          for kind in probe standard; do
            ids=$(awk -F'\t' -v k="$kind" 'NR > 1 && $2 == k { print $1 }' "$d/manifest.tsv" | paste -sd,)
            run "$d" "$PROVER_REPS" circuit CIRCUIT_PROVE=1 QUERIES="$ids"
          done ;;
        fe-*) run "$WL/built/$fam" "$PROVER_REPS" exact-g16 ;;
      esac
    done ;;
  *) done_line error part; exit 0 ;;
esac
done_line "$STATUS" "$PART"
