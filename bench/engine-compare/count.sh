#!/usr/bin/env bash
# count.sh <name> sp2b|watdiv [query,query]   answers and instructions per query, on one thread
# DATA = folder with sp2b.ttl and watdiv.nt, QUERIES = folder with sp2b/ and watdiv/ (default: queries)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); export QUERIES=${QUERIES:-$here/queries} RAYON_NUM_THREADS=1
d=$here/out/$1-$2; rm -rf "$d"; mkdir -p "$d"
"$here/out/$1" "$2" 1 "${3:-all}" clean time > "$d/answers.txt"
CG=1 valgrind --tool=callgrind --zero-before=compare::measured_query --dump-after=compare::measured_query \
  --callgrind-out-file="$d/ir" "$here/out/$1" "$2" 1 "${3:-all}" clean time > "$d/query.log" 2> "$d/valgrind.log"
python3 "$here/compare.py" collect "$d"; rm -f "$d"/ir.*
