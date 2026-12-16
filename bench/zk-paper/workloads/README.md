# Credential-sized benchmark workloads

Five workload families for the ZK SPARQL benchmarks: WatDiv, LUBM, BSBM and
SP2Bench (vocabularies and standard queries from `bench/<name>/`), plus the
generic queries of the paper's own credential catalogue. Each family has its
standard queries and one query for every probe on the "features we want" list
(179), so every feature can be compared across every benchmark and proof
method. Every query has its own case: the credentials a holder presents for
it, at most four of at most 64 statements each (the envelope every proof
method admits), with every reference answer within 64 rows.

```sh
python3 bench/zk-paper/workloads/build.py <out>                     # data, queries, manifests
SCALE=small python3 bench/zk-paper/workloads/build.py <out-small>   # <family>-small: little fill
python3 bench/zk-paper/workloads/check.py <out> <sparq-cli> --strict  # coverage + reference answers
```

- `probes.py`: each probe's feature class, a regular expression its realised
  query must still match, and a template over role placeholders.
- `families.py`: per family, the predicates bound to each role, which
  predicates take IRIs, literal datatypes, standard queries and their
  adaptations (DESCRIBE left out; OFFSETs scaled to credential size).
- `build.py`: a standard query's case holds two matches of it (constants
  kept, fresh values for variables); a probe's case holds eight role entities
  with the probe datatypes (blank nodes only for the probes that need them).
  Each case is filled with further matches of the family's standard queries
  and packed by subject into credentials, each with a credential envelope
  (VC root and profile type, subject, issuer, validFrom); credential i is
  signed by issuer i, so every case has as many issuers as credentials.
  Generated IRIs and strings fit the circuit's default opening profile (64-
  byte IRIs, 65-byte lexical forms); some BSBM and LUBM vocabulary IRIs do
  not, and those cases are refused by that profile. The data is
  generated here, deterministically, in each benchmark's vocabulary; it is
  not a slice of the official generators' output. `cases/<id>/dataset.trig`
  is the verifier's view: the credential merge as the default graph, one
  blank-named graph per credential, and the verified-issuer graph.
  Answers that are empty or false by design keep the query's own predicates
  out of their filler. `SCALE=small` writes `<family>-small`: a standard
  query's case gets at most 16 filler statements (48 for SP2Bench q05a and
  q12a), and a probe's case has no filler and keeps only the role statements
  whose predicates the query names (eight statements if none resolve, e.g.
  under BASE).
- `limits.json`: per-case fill budgets that keep answers within 64 rows
  (`check.py --fit` writes it; 0 means one match and no fill).
- `check.py`: fails if any family lacks a query for a wanted probe, if the
  reference engine errors on any query, if a standard query has no matches,
  if an answer exceeds 64 rows, or if an answer that is empty by design is
  not; records every answer with its projected variables and whether the
  outermost query orders it (answers SPARQL leaves open, such as SAMPLE or
  LIMIT without ORDER BY, are marked and left unchecked by the runner) and
  `coverage.tsv` (probe x family).
- `run-vm.sh`: runs the `measure_workload` driver of `proof-methods/answers`
  over `built/` and `built-small/`, one part per machine (`full`: every
  method's protocol and engine layers and circuit admission, then exact
  Groth16 proving; `small`: the same, then exact and Noir circuit proving on
  the same small cases), with one step record per driver run (expected and
  written records, exit status).
