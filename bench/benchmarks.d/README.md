# `bench/benchmarks.d/`: the benchmark registry

Every benchmark and measurement in the repository, one TOML file per suite. Two pull
requests about different suites never touch the same file. The guide to running them is
[`bench/CATALOG.md`](../CATALOG.md). What was measured is in
[`research/BENCHMARKS.md`](../../research/BENCHMARKS.md).

```sh
python3 scripts/lib/bench_registry.py list        # every suite, by category
python3 scripts/lib/bench_registry.py invoke sp2b # the command of one suite
python3 scripts/lib/bench_registry.py coverage    # every crate, and what measures it
```

## The files

- `<suite>.toml` holds one `[[benchmark]]` entry with `id = "<suite>"`.
- A small family that shares its source is one file named after the common start of the ids:
  `cli.toml` holds `cli-ingest`, `cli-scaling` and the others.
- A crate without a live suite needs a reason. It goes in a file of its own,
  `<crate>.toml`, or beside the suite that has the crate's name:

  ```toml
  [crate_exemptions]
  sparq-example = "Thin binding, measured through sparq-engine"
  ```

`scripts/lib/bench_registry.py` is the only reader. It refuses a duplicate id, an unknown
field, a file whose name does not match what is in it, and a file that does not parse. Do
not commit an assembled copy: it would bring the merge conflicts back.

Check an `invoke` command against the script it calls before you change it.

SPARQL constructs have a check of their own: `crates/sparq-bench/tests/sparql_features.rs`
fails when the parser knows a construct that no query of `bench/operators/`,
`bench/builtins/` or `bench/sparql-features/` uses.

## The fields

| field | meaning |
|---|---|
| `id` | stable name |
| `crates` | the workspace packages that this suite measures, not those that only run it |
| `name` | title for people |
| `category` | `parse`, `ingest`, `query`, `serve`, `inference`, `zk`, `compression`, `scaling`, `conformance` or `storage` |
| `measures` | what, and in which units |
| `invoke` | the exact command, with paths from the repository root unless noted |
| `source` | the files that define the command |
| `dataset` | where the data comes from, how to get or generate it, and its rough size |
| `quiet_box_sensitive` | `true`: wall-clock numbers that need an idle machine. `false`: counts, bytes or correctness, which survive load |
| `pinning` | the commit, seed or dataset version that must stay fixed |
| `records_to` | where the results go |
| `status` | `ok` for a live suite. Only `ok` counts as covering a crate. The others: `active`, `implemented`, `harness-ready`, `diagnostic`, `external-cost`, `planning`, `stale`, `broken` |
| `featured` | optional. `false` marks a suite that has no row on the dashboard on purpose, such as an internal harness |

`scripts/check-new-bench-registered.py` checks that a new `bench/<suite>/` is registered
here, and that a capability suite has a row in `FEATURED_SUITES` in
`bench/dashboard/dashboard.js` or `featured = false`. Families that are not capabilities
(`cli-*`, `hw`, `ci`, `serve`, `memtier`, `parse`, `compress`, `wikidata` and a few more in
that script) need neither.
