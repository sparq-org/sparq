<!-- [SONNET-4.6] sq-hmd7l.23 — KGE link-prediction quality comparison. -->
<!-- internal-stub -->
# KGE link-prediction quality bench

The default and `--smoke` print the same citation table from `published-numbers.tsv`.
The same-box mode `--measure` exits 1.

## Running

```sh
bash bench/kge/run.sh --published-only   # exit 0, emits citation table
```

`SHOW_SPARQ_SYNTHETIC=1` also runs `KGE_ABLATION_BIN` if executable
(default `target/release/examples/kge_ablation`). Keep those synthetic rows
separate from the published results. See `research/gap-kge-2026-07.md`.
