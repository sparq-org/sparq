# Read replicas for the native Solid server

## Publish the writer's journal

Build the native binary with `cargo build -p sparq-lws-core --features log-shipping`.
This opt-in feature includes the embedded index, the object backend, Redis replay
support and envelope encryption support. It leaves encryption off by default.

Use one writer. Give it its own `SOLID_SERVER_DATA_DIR` and point
`SOLID_SERVER_BLOB_URL` at the shared object store. The native filesystem blob
backend performs startup maintenance on local temporary files and is refused.
Use `file://` through the object adapter only for local testing. Keep the private
feed off the public ingress. It contains the whole index, including ACLs, private
metadata and, with encryption, wrapped data keys.

| Writer variable | Default | Effect |
| --- | --- | --- |
| `SOLID_SERVER_SHIP_TOKEN` | unset | Use a random bearer token of at least 32 printable ASCII characters without spaces, distinct from the snapshot and drain tokens. It enables both routes and grants access to the whole index. |
| `SOLID_SERVER_SHIP_MAX_BYTES` | 1073741824 | Positive size cap in bytes for the retained journal. Old closed segments are removed first. The active segment can exceed the cap for one large frame. |
| `SOLID_SERVER_RECLAIM_DELAY_SECS` | 60 with shipping, zero otherwise | Positive seconds from a committed reclaim marker until deletion can start. Snapshot pins still protect bytes. |
| `SOLID_SERVER_SNAPSHOT_TOKEN` | unset | Separate credential to take [online snapshots](native-storage.md#online-snapshots). |
| `SOLID_SERVER_REPLAY_REDIS_URL` | unset | Select the shared DPoP proof database. With shipping enabled the server uses SET NX and GET on `sparq:lws:replay-store-id` at boot to identify the database without disclosing its URL. |

The cap and delay require the feed token. Use `SOLID_SERVER_PROTOCOL=solid`
(the default) for a replica deployment. A writer in LWS mode has a different
fingerprint. A binary built without `log-shipping` rejects shipping settings.

### Private POST routes

Send `Authorization: Bearer <feed token>`. Other methods still address Solid
resources at these paths. A bad credential gets `401`. A draining writer
refuses new operator requests with `503`.

- `POST /admin/ship/head` needs no body. It reads memory only and returns JSON.
  `position` is the published position as 32 lowercase hexadecimal timeline
  digits, a dot and a positive decimal sequence number. `oldest` is the oldest
  position from which the feed can still resume on this history. Monitor both,
  `log_max_bytes` and `latest_image` (null or an object with `timestamp`,
  `position` and `resumable`). Size retention to cover the time to copy and
  open an image. `fingerprint` identifies the storage and interpretation of
  records. `replay_id` identifies Redis and is null with in-memory replay.
  `reclaim_delay_secs` reports the configured delay.
- `POST /admin/ship` takes JSON such as
  `{"timeline":"0123456789abcdef0123456789abcdef","after":23}`.
  A `200` contains consecutive binary SPQSHIP1 entries starting just after that
  position, ending at or before the published position. `204` ends a short wait
  at the head. Malformed cursors give `400`. A cursor ahead of the writer or
  outside its history gives `409`. An expired cursor gives `410`. A storage
  failure gives `503`.

### Writer restarts and restore

A shipping writer uses `root-writer` and stores retained segments in
`<data>/ship/`. A normal restart starts a descendant timeline and repairs the
log. Its online snapshots carry `root-image` and a `position` file. Use
`sparq-lws-core restore-snapshot <timestamp>` on the stopped writer. Restore
checks the manifest and blob inventory with up to 64 simultaneous object
checks. A missing object or failed check cancels the remaining probes and
stops restore before replacement. A successful restore retires encrypted write keys and
returns the index to `root`. The next shipping start creates a new history.
Take a new snapshot after restoring or switching shipping off and on. Never
roll back a live directory or start a second writer on a copy.

To disable shipping, start this build without the feed token, size cap or
delay. Wait for pending reclaims to finish before downgrading the binary.
Older builds cannot open shipping roles or restore shipping images.

Rust integrations can open the writer with
`EmbeddedSparqClient::open_shipping_writer`, sample `ship_reader()` and
`latest_shipping_image()`, and call `RedisReplayStore::shipping_identity()`
at boot. Configure `CompositeStore::delay_reclaims` before recovery.
