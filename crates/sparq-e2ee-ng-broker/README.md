# sparq-e2ee-ng-broker

<!-- internal-stub -->

The opaque broker of the E2EE-NG profile: it stores encrypted blocks by topic and
passes signed announcements on. Internal to the sparq workspace and opt-in
(`publish = false`, not a default member).

- **Does:** speaks `sparq_e2ee_ng::broker_protocol`; checks admission grants,
  announcements and epoch advances; enforces frame, request-rate, topic and
  storage limits; expires unpinned blocks (owners should pin, or a topic can be
  taken over once it has expired); optionally keeps an append-only
  journal. `Broker` has no IO, `MemoryTransport` connects a client in the same
  process, `sparq-e2ee-ng-brokerd` serves TCP and, with the feature `websocket`,
  also browsers.
- **Does not:** receive keys, repository ids or query text; provide TLS (use a
  proxy); authenticate readers (a topic id is enough to fetch its ciphertext);
  replicate. Without `--journal`, a restart loses everything.

```sh
cargo run -p sparq-e2ee-ng-broker -- --listen 127.0.0.1:9425 --journal ./broker.journal
```

Research-grade and externally unaudited (`sq-qhy4`). Usage:
[`skills/e2ee-ng/SKILL.md`](../../skills/e2ee-ng/SKILL.md). Design:
[`research/e2ee-nextgraph-variant-gpt56-2026-07.md`](../../research/e2ee-nextgraph-variant-gpt56-2026-07.md) §8.4.
