#!/usr/bin/env bash
# [OPUS-4.8] WatDiv per-commit runner — self-contained. Ensures the fixed SF=1 corpus
# exists (via gen.sh), builds sparq-cli if needed, runs the 16 per-commit Basic-Testing
# queries in count + materialize + json modes, prints the count-mode result table, and
# HARD-CHECKS the count-mode solution counts against expected-rows.tsv (exit 1 on mismatch
# = a correctness regression). This is what CI calls.
#
#   bench/watdiv/run.sh [scale-factor=1]
#
# Heavy-tier queries (queries-heavy/: F1/F4/C1/C2) are EMPTY at SF=1 and are NOT run here;
# they belong to the EC2/nightly SF>=10 tier. See bench/watdiv/README.md.
set -euo pipefail

SF="${1:-1}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"        # repo root
GEN="$HERE/gen.sh"
QDIR="$HERE/queries"
EXP="$HERE/expected-rows.tsv"

CLI="$ROOT/target/release/sparq-cli"
if [ ! -x "$CLI" ]; then
  echo "[watdiv] building sparq-cli (release)..." >&2
  ( cd "$ROOT" && cargo build --release -p sparq-cli >/dev/null )
fi

echo "[watdiv] ensuring SF=$SF corpus..." >&2
CORPUS="$(bash "$GEN" "$SF")"
[ -s "$CORPUS" ] || { echo "[watdiv] FATAL: corpus not produced" >&2; exit 1; }
echo "[watdiv] corpus: $CORPUS ($(wc -l < "$CORPUS") triples)" >&2

# Smoke materialize + json (catches serialization-path regressions; output discarded).
for mode in materialize json count; do
  COUNTS="$("$CLI" bench "$CORPUS" ntriples "$QDIR" 3 "$mode")"
  # JSON measures bytes. Only count mode is compared to the pinned counts.
  awk -F'\t' -v mode="$mode" '
    NR==FNR { if (NF && $1 !~ /^#/) expected[$1]=$2; next }
    NF != 3 || !($1 in expected) || seen[$1]++ || $2 !~ /^[0-9]+$/ ||
        (mode=="count" && "x" $2 != "x" expected[$1]) {
      print "ERROR: unexpected, duplicate or incorrect " mode " row: " $0; bad=1
    }
    END {
      for (q in expected) if (!(q in seen)) {
        print "ERROR: missing " mode " query " q; bad=1
      }
      exit bad
    }
  ' "$EXP" - <<< "$COUNTS" >&2
done

echo "[watdiv] count-mode results (name<TAB>rows<TAB>min_us):" >&2
echo "$COUNTS"
echo "[watdiv] OK — all $(grep -cvE '^\s*#|^\s*$' "$EXP") per-commit queries match expected-rows.tsv" >&2
