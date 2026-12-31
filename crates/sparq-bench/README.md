<!-- sq-4kr5: internal-stub README for a publish=false crate. -->
# sparq-bench

Internal benchmark and differential harness for [sparq](../../README.md).
It compares query answers and reports timings and memory use for the
[benchmarks dashboard](https://sparq.jeswr.org/dev/bench).

`fuzz [seed_start] [count] [category] [--jena]` defaults to `0 1000 all` and
in-process Oxigraph. Add `--jena` for a second reference. Put Java 21 on
`PATH` and set `JENA_HOME` to the unpacked Apache Jena 5.2.0 directory.
Missing Java or an unusable distribution fails startup.

```sh
cargo run -p sparq-bench --features value-join --profile release-fast -- fuzz 0 1000 typed
cargo run -p sparq-bench --features value-join --profile release-fast -- fuzz 650 1 typed --jena
```

[`sparq-difftest`](../sparq-difftest/README.md) compares each pair by value.
The summary counts answers, skips, failures and [reviewed divergences](../../bench/differential-divergences.json).
`SPARQ_FUZZ_DIVERGENCES` can point to a replacement registry with the same classes.
Wrong sparq answers, unreviewed splits and oracle failures exit nonzero.
See the [design record](../../research/differential-testing-value-level.md) for nightly coverage and replay.

[`fuzz-replay`](../../bench/zk-bindings/engine-replay.md) retains raw storage observations.
`update-fuzz` checks UPDATE sequences through both sparq update paths against Oxigraph. A third
of them have the nested patterns of `fuzz` in their `WHERE`.
See [AGENTS.md](../../AGENTS.md) for contributor guidance.

## License

[MIT](../../LICENSE).
