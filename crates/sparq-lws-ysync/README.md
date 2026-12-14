# sparq-lws-ysync

<!-- internal-stub -->

The native Solid and LWS servers share this internal Yjs relay built on `yrs`.
`RoomStore` and `Authorizer` adapt storage and access decisions independently of HTTP.

Rooms broadcast accepted edits before asynchronous, per-author log writes.
Each log resource begins with a fixed envelope: a four-byte update or snapshot
marker, a big-endian millisecond timestamp and a big-endian ordering suffix,
followed by a Yjs v1 update. Loading orders envelopes, selects the newest
snapshot and applies updates at or after its timestamp. Listing order breaks
snapshot ties. After errors the relay checks a bounded history of keys against
the log, including omitted known files. Updates use the latest of the clock,
queued timestamp and newest observed header. Admission reserves space for each
possible copy and newer edits, even when multiple calls share a key.
Compaction checks writer authority before reading the log and backs off without
progress. Reload reads outside the room lock and retains concurrently recorded
files. Compaction confirms snapshot creation before deleting any folded resources.
The relay relists once if a listed member disappears before its read.
Compaction reuses a lone snapshot only if it includes all live edits and deletions.

`Relay`, `Limits`, `Session` and `Changes` support bounded room admission,
single-use tickets, presence cleanup, retried flushes and event-driven ingestion.
`Relay::settle` waits until every loaded room has stored its accepted updates and
stops compaction, for a host that checkpoints its store after the last session left.
The native HTTP adapter is enabled with `sparq-lws-core/crdt-sync`.
See `skills/solid-lws-server/references/collaboration.md` for the wire contract.

Test with `cargo test -p sparq-lws-ysync` and `cargo test -p sparq-lws-core --features crdt-sync`.
The optional JavaScript peer fixture is documented under
`crates/sparq-lws-core/tests/fixtures/crdt-interop/README.md`.
