# `competitors.d/`: the dashboard's comparison data

Numbers for other engines, gathered once and pinned to a version, a machine and a source.
They are not measured again on each commit. One file per suite, so two pull requests about
different suites never touch the same file.

`scripts/lib/bench_registry.py` checks and joins the files. `bench.yml` writes the result
as `competitors.json` when it publishes the dashboard, and `site/scripts/sync-benchmarks.mjs`
reads the same result for the site. Do not commit a joined copy. To look at the dashboard on
your own machine, write the (git-ignored) file first:

```sh
python3 scripts/lib/bench_registry.py competitors > bench/dashboard/competitors.json
```

This is not the gather registry. How to install and run each engine is in
[`bench/competitors.json`](../../competitors.json).

## The files

- `shared.json`: when and how the data was gathered, and the engines that no single suite
  owns. Its engines are the first columns of the dashboard's tables.
- `<suite>.json`, written by hand. `"suite"` repeats the file name. The rest is optional:
  - `engines`: `[{ id, label, version, env, source }]`, one more column each. An id may
    appear in one file only.
  - `values`: `{ "<metric>": { "<engine id>": number } }`, in the metric's own unit. The
    metric is the full name, or the name without `_us`. A missing cell shows `n/a`.
  - `references`: `[{ suite, engine, version, env, scale, metric, value, unit, regime, source, caveat }]`,
    cited numbers at their own scale and on their own machine. Here `suite` is a key of
    `FEATURED_SUITES` in `dashboard.js`, such as `"Deep Taxonomy"`. A `null` value shows
    `n/a (not gathered)`.
- `<suite>.same-box.json`, generated from the raw results by
  `scripts/bench/ingest-canonical-competitors.mjs`. Do not edit these.

## What may go in

A number goes into `values` only if it was measured on the same dataset, at the same scale
and in the same regime as the dashboard's metric. The dashboard's own series runs at a small
scale on a GitHub-hosted runner, so most cells stay `n/a`. A number from another scale or
machine goes into `references`, where the page shows it below the table with its own scale,
machine and source, and never in the same row. Oxigraph is an embedded dependency with no
numbers at the dashboard's scale. RDFox has only figures from its vendor and from papers
(`research/inference-sota.md` §1.1). Both keep their column and show `n/a`.

To fill a cell, gather on a quiet machine at the dashboard's scale
(`scripts/gather-competitors.sh --run --only <id>`, see [`bench/CATALOG.md`](../../CATALOG.md))
and commit the reviewed numbers here.

## The SHACL values

`shacl.json` holds the validation time per workload in microseconds, from one gather on a
temporary AWS c7g.xlarge at commit f271b74, with the same data and shapes as the dashboard's
SHACL suite. The violation counts were compared before any time was recorded:

- sparq, Jena and pySHACL agree on `cardinality` (149), `class_nodekind` (125),
  `datatype_range` (1874) and `sparql_constraint` (3738).
- On `node_paths` sparq and Jena report 1802 and pySHACL reports 3604, because pySHACL does
  not split the `sh:node` recursion between shapes in the same way. Its time is for a
  different result count. `bench/shacl/expected.tsv` gives sparq's counts.
  `scripts/bench-adapters/cross_check_shacl.sh` compares the engines.

The machine is not the one that runs the dashboard's own series. Use these times to order the
engines, not as absolute numbers.
