<!-- #2948: internal-stub README for a publish=false crate. -->
# sparq-pod-mirror

A local copy of what one reader may read in many Solid pods, for questions that no pod should
see.

- `Mirror::load` copies the view of each pod with one query. `Mirror::graph` then has one named
  graph for each resource, and the union of all as the default graph.
- `Mirror::query` answers SELECT and ASK with the resources behind each solution. It asks the
  pods for these resources again first. What the reader may not read any more disappears from
  the answer and from the copy. `Mirror::confirm` does the same for any other search.
- `Mirror::search` ranks texts by words with the scores of one index over all pods, and
  `Mirror::nearest` by meaning, with an embedder that you choose. `Mirror::find` joins both.
- `Mirror::with_schema` makes queries find what follows from statements such as "each student is
  a person". Only whoever defines a term can say what it means, or the reader.
  `Schema::rewrite` does the same for queries to pods that are not copied.
- A pod that fails is left out and is in `Answer::missing`. An answer that needs all pods, such
  as a count, is then `None`.
- `cargo run --release --example measure` compares the copy with asking the pods each time.

How to use it: [`skills/federated-planning/SKILL.md`](../../skills/federated-planning/SKILL.md).
Design: [`research/search-across-solid-pods.md`](../../research/search-across-solid-pods.md).
Contributing: [`AGENTS.md`](../../AGENTS.md).

> **Internal crate, not published** (`publish = false`).

## License

[MIT](../../LICENSE).
