#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "Usage: bash $0 <before sparq-cli> <after sparq-cli>" >&2
  exit 2
fi

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
mkdir "$scratch/queries"
awk 'BEGIN {
  for (i = 0; i < 250000; i++) {
    printf "<urn:s:%d> <urn:p> \"-%d\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n", i, 2 * (1 + i % 500)
  }
}' > "$scratch/data.nt"

query() {
  printf 'PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\nSELECT ?s WHERE { ?s <urn:p> ?v %s }\n' "$2" > "$scratch/queries/$1.rq"
}

query direct 'FILTER(-?v > 500)'
query wrapped 'FILTER(-(+?v) > 500)'
query constant 'FILTER(-?v > -("-500.1"^^xsd:decimal))'
query query_local 'BIND(?v - 1 AS ?local) FILTER(-?local > 500)'
query arithmetic 'FILTER(-(?v + 1) > 500)'

run() {
  RAYON_NUM_THREADS=1 "$3" bench "$scratch/data.nt" ntriples "$scratch/queries" 7 count > "$scratch/run.tsv"
  diff -u <(printf '%s\t%s\n' arithmetic 125000 constant 125000 direct 125000 query_local 125500 wrapped 125000) \
    <(cut -f1,2 "$scratch/run.tsv")
  awk -v pair="$1" -v variant="$2" '{ print pair "\t" variant "\t" $0 }' "$scratch/run.tsv"
}

printf 'pair\tvariant\tquery\trows\tbest_us\n'
for pair in {1..6}; do
  if (( pair % 2 )); then
    run "$pair" before "$1"
    run "$pair" after "$2"
  else
    run "$pair" after "$2"
    run "$pair" before "$1"
  fi
done
