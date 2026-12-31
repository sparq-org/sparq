<!-- internal-stub -->
# sparq-reason-diff

Internal (`publish = false`) differential-test harness: diffs `sparq-reason`'s
OWL 2 RL closure (via its public `materialize(Profile::OwlRl, ..)`) against
pre-captured golden vectors from the Python `owlrl` reference implementation,
over the hand-picked corpus in `bench/reason-diff/rl/`.

The corpus is blank-node-free and puts no user data at a W3C-vocabulary subject;
the harness rejects a case that breaks either rule. Goldens are captured **offline** by `bench/reason-diff/rl/capture.py` (tool
versions pinned in each `.expected` header) — owlrl never runs in CI. Both
sides are normalized to a sorted canonical N-Triples multiset; any mismatch
fails loud unless the case carries an explicit `PERMANENT` disposition whose
pinned symmetric difference matches exactly (`*.disposition` ledger, per the
sq-pbz04.1 audit precedent).

Each golden file needs one nonempty `# tool:` header. Each disposition needs
one declaration, one reason and at least one nonempty difference entry.
Both files reject blank nodes. Literals and IRIs can contain `_:`.

Everything is behind the `rl-oracle` feature (default build is an empty lib):

```sh
cargo test -p sparq-reason-diff --features rl-oracle \
    rl_differential_vs_owlrl_golden -- --nocapture
```

## License

MIT OR Apache-2.0 (workspace).
