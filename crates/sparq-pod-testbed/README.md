<!-- #2948: internal-stub README for a publish=false crate. -->
# sparq-pod-testbed

Generated private Solid pods in one process, for tests of queries over many pods.

- `World::generate(seed, pods)` makes people with profiles, address books, notes, events and
  replies, and says who may read which document. The same seed gives the same world.
- `Testbed::start(world)` runs one `sparq-lws-core` server for each pod on this machine.
  `client(reader)` signs in to all of them, `set_fault` makes a pod late, refuse or break off,
  and `take_exchanges` returns every request with its answer. `set_readers`, `write` and
  `delete` change the documents of a running pod.
- `World::questions()` has one question of each kind in words and as SPARQL. The correct
  answer is that of the query over `World::view(reader)`, the merged documents that the
  reader may read.
- `Testbed::disclosed` lists the values that a pod got and that came from other pods.

`tests/federation.rs` checks the federated client over these pods: exact answers, nothing
beyond the reader's rights, no silent gaps, and which values go from pod to pod.

> **Internal tooling, not published** (`publish = false`).

Design: [`research/search-across-solid-pods.md`](../../research/search-across-solid-pods.md).
Contributing: [`AGENTS.md`](../../AGENTS.md).

## License

[MIT](../../LICENSE).
