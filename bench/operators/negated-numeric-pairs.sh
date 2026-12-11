#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "Usage: bash $0 <before sparq-cli> <after sparq-cli>" >&2
  exit 2
fi

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
mkdir "$scratch/queries"
awk 'function triple(i, predicate, value, type) {
  printf "<urn:s:%d> <urn:%s> \"%s\"^^<http://www.w3.org/2001/XMLSchema#%s> .\n", i, predicate, value, type
}
BEGIN {
  for (i = 0; i < 250000; i++) {
    slot = i % 10
    triple(i, "p", -2 * (1 + i % 500), "integer")
    zero = slot < 7 ? 0 : slot == 9 ? 1 : -1
    triple(i, "zero", zero, "integer")
    triple(i, "float-zero", zero, "float")
    triple(i, "double-zero", zero, "double")
    triple(i, "double-range", slot < 7 ? 500.5 : slot == 7 ? 499.5 : 501.5, "double")
    triple(i, "integer-tie", slot < 7 ? -500 : slot == 7 ? -499 : -501, "integer")
    triple(i, "decimal-tie", "-500.0000000000000000000" (slot < 7 ? 1 : slot == 7 ? 0 : 2), "decimal")
    triple(i, "plain-decimal", "500.0000000000000000000" (slot < 7 ? 1 : slot == 7 ? 0 : 2), "decimal")
  }
}' > "$scratch/data.nt"

query() {
  printf 'PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\nSELECT ?s WHERE { ?s <urn:%s> ?v %s }\n' \
    "${3:-p}" "$2" > "$scratch/queries/$1.rq"
}

query direct 'FILTER(-?v > 500)'
query wrapped 'FILTER(-(+?v) > 500)'
query constant 'FILTER(-?v > -("-500.1"^^xsd:decimal))'
query query_local 'BIND(?v - 1 AS ?local) FILTER(-?local > 500)'
query arithmetic 'FILTER(-(?v + 1) > 500)'
query nested 'FILTER(-(-?v) < -500)'
query zero_eq 'FILTER(-?v = 0)' zero
query zero_ge 'FILTER(-?v >= 0)' zero
query zero_gt 'FILTER(-?v > 0)' zero
query integer_tie 'FILTER(-?v = 500)' integer-tie
query decimal_tie 'FILTER(-?v >= 500.00000000000000000001)' decimal-tie
query float_zero_eq 'FILTER(-?v = "0"^^xsd:float)' float-zero
query double_zero_eq 'FILTER(-?v = "0"^^xsd:double)' double-zero
query double_range 'FILTER(?v >= -("-500.5"^^xsd:decimal))' double-range
query plain_decimal_eq 'FILTER(?v = 500.00000000000000000001)' plain-decimal
query plain_decimal_ge 'FILTER(?v >= 500.00000000000000000001)' plain-decimal
query plain_decimal_gt 'FILTER(?v > 499.9)' plain-decimal

printf '%s\t%s\n' arithmetic 125000 constant 125000 decimal_tie 225000 direct 125000 \
  double_range 225000 double_zero_eq 175000 float_zero_eq 175000 integer_tie 175000 nested 125000 \
  plain_decimal_eq 175000 plain_decimal_ge 225000 plain_decimal_gt 250000 query_local 125500 wrapped 125000 \
  zero_eq 175000 zero_ge 225000 zero_gt 50000 > "$scratch/expected.tsv"

run() {
  RAYON_NUM_THREADS=1 "$3" bench "$scratch/data.nt" ntriples "$scratch/queries" 7 count > "$scratch/run.tsv"
  diff -u "$scratch/expected.tsv" <(cut -f1,2 "$scratch/run.tsv")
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
