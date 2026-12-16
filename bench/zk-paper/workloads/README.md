# Credential-sized benchmark workloads

Five workload families for the ZK SPARQL benchmarks: WatDiv, LUBM, BSBM and
SP2Bench (vocabularies and standard queries from `bench/<name>/`), plus the
generic queries of the paper's own credential catalogue. Each family has four
credentials of at most 256 triples, its standard queries, and one query for
every probe on the "features we want" list (179), so every feature can be
compared across every benchmark and proof method.

```sh
python3 bench/zk-paper/workloads/build.py <out>          # data, queries, manifests
python3 bench/zk-paper/workloads/check.py <out> <sparq-cli>  # coverage + reference answers
```

- `probes.py`: each probe's feature class, a regular expression its realised
  query must still match, and a template over role placeholders.
- `families.py`: per family, the predicates bound to each role, which
  predicates take IRIs, literal datatypes, standard queries and their
  adaptations (DESCRIBE left out; OFFSETs scaled to credential size).
- `build.py`: instantiates every standard query twice (constants kept, fresh
  values for variables), adds eight role entities with the probe datatypes,
  fills towards 4 x 256 triples with further matches, and packs the triples by
  subject into four credentials. The data is generated here, deterministically,
  in each benchmark's vocabulary; it is not a slice of the official generators'
  output. `dataset.trig` is the verifier's view: the credential merge as the
  default graph, one named graph per credential, and the verified-issuer graph.
- `check.py`: fails if any family lacks a query for a wanted probe, if the
  reference engine errors on any query, or if a standard query has no matches;
  records every answer and `coverage.tsv` (probe x family).
