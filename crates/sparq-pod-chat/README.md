<!-- #2948: internal-stub README for a publish=false crate. -->
# sparq-pod-chat

Questions in everyday words about the data in many private Solid pods, with a source for each
statement. It works on a local copy (`sparq-pod-mirror`), so no pod sees a question.

- `Conversation::ask` lets one language model plan searches and SPARQL queries, runs them, and
  lets a second model write the answer from numbered lines of evidence.
- The planner sees no text or value from a pod. The writer sees the evidence, and nothing that it
  writes starts a search or a request.
- A later question can use what earlier steps find. They run again each time, so data that the
  reader may not read any more is in no later answer.
- `Reply` has the sentences with their evidence and its resources, the pods that are missing,
  what was left out, and the statements about classes and properties that were used.

You connect the models through the `Llm` trait of `sparq-nlq`. The tests use written replies.

How to use it: [`skills/federated-planning/SKILL.md`](../../skills/federated-planning/SKILL.md).
Design: [`research/search-across-solid-pods.md`](../../research/search-across-solid-pods.md).
Contributing: [`AGENTS.md`](../../AGENTS.md).

> **Internal crate, not published** (`publish = false`).

## License

[MIT](../../LICENSE).
