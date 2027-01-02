# Read replicas for the native Solid server

## Publish the writer's journal

The published container image can be a writer and a replica, with every
[object provider](blob-object.md). For a native binary, build with
`cargo build -p sparq-lws-core --features log-shipping`.
This opt-in feature includes the embedded index, the object backend, Redis replay
support and envelope encryption support. It leaves encryption off by default.
For cloud storage, enable the object provider on both sides.
For example, an S3 build uses
`cargo build --release -p sparq-lws-core --features log-shipping,sparq-lws-blob-object/aws`.
Use `sparq-lws-blob-object/azure` or `sparq-lws-blob-object/gcp` for the other providers.

Use one writer. Give it its own `SOLID_SERVER_DATA_DIR` (which selects
`PSS_SPARQ_BACKEND=embedded`) and point `SOLID_SERVER_BLOB_URL` at a private
prefix in the shared object store. Use `SOLID_SERVER_BLOB_OPTIONS` for provider
options such as a custom endpoint. The native filesystem blob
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
  at the head. Malformed cursors give `400`. A cursor body that takes longer
  than two seconds gives `408`. Replicas retry `408` like a lost connection.
  A cursor ahead of the writer or outside its history gives `409`. An
  expired cursor gives `410`. A storage failure gives `503`.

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

## Deploy a writer and strict read replicas

Give each process its own local data directory. Share only the object store
and the Redis replay database. Use the same server build on all hosts. Each
replica pulls the index directly from the one writer. It only needs read
access to the objects. Keep the writer's private endpoint on a trusted
network and use TLS. Never route the feed back through a pool of replicas.

### What must match

- Keep the same `SOLID_SERVER_BASE_URL` (the client's public origin),
  `SOLID_SERVER_PROTOCOL=solid`, object backend and exact
  `SOLID_SERVER_BLOB_URL`. Use the same underlying bucket, prefix and service
  endpoint even if the credentials differ. Configure the same encryption
  format, key provider, access to the same keys and
  `SOLID_SERVER_CRYPT_POD_SCOPE`. The fingerprint checks the recorded format,
  object URL, base URL, protocol and pod scope. It cannot tell where DNS or
  provider options send requests.
- Use one `SOLID_SERVER_REPLAY_REDIS_URL` database, including its database
  number, with room to retain every proof for its entire replay window.
  Disable eviction. Do not copy the store ID into another database. Each
  instance obtains the ID at startup. A replica checks it on each head
  response. In-memory replay is refused on a replica. A writer using it can
  publish images, but no replica can serve from that feed.
- Keep authentication and authorization settings aligned yourself. Use
  identical `SOLID_SERVER_ACCESS_CONTROL`, `SOLID_SERVER_TRUSTED_ISSUER`, `SOLID_SERVER_AUDIENCE`,
  `SOLID_SERVER_BIDIRECTIONAL`, `SOLID_SERVER_JWKS_CACHE_TTL_SECS`, identity
  host settings, trusted keys, WebID checks, accepted proof windows and
  clock settings. Match the public Host and URL seen by proof verification,
  CORS policy, history settings, enabled authentication methods and query
  limits. Keep development exceptions such as `SOLID_SERVER_ALLOW_LOOPBACK`
  off in production. These policies are outside the fingerprint.
- Use ordinary DPoP on replicas. A replica refuses startup when
  `SOLID_SERVER_DPOP_SK` is enabled (`1` or `true`, off by default).
  Session keys belong to the process that issued them. If the writer
  enables DPoP-SK, route session establishment and all session-attested
  requests, including reads, to that writer.

### Configure each replica

| Replica variable | Default | Effect |
| --- | --- | --- |
| `SOLID_SERVER_DATA_DIR` | unset | Required local directory for this replica only. Use a new or empty directory at bootstrap. |
| `SOLID_SERVER_REPLICA_OF` | unset | Writer HTTPS origin with no path, credentials, query or fragment. HTTP is accepted only for a literal loopback IP. The client follows no redirects. |
| `SOLID_SERVER_SHIP_TOKEN` | unset | Same private token as the writer. Set it for bootstrap and for serving. |
| `SOLID_SERVER_REPLICA_CA_FILE` | unset | Path to a PEM certificate bundle for a private authority. Only the writer client trusts these certificates in addition to the bundled public roots. An unreadable, empty or invalid bundle prevents startup. TLS certificate and hostname checks stay on. |
| `SOLID_SERVER_REPLICA_WAIT_MS` | 5000 | Positive total wait in milliseconds for a fresh head and catch-up, including repeated calls. |
| `SOLID_SERVER_REQUEST_TIMEOUT_SECS` | 30 | Request and query deadline in seconds. With the query route enabled a replica refuses zero. |
| `SOLID_SERVER_LWS_SPARQL_BARRIER_MS` | 500 | How long one query may hold back the feed, in milliseconds. A replica refuses to start unless this is less than the replica wait. |

The writer's reclaim delay must **exceed** the replica wait plus the query
deadline. Without the query route only the wait counts. Check units when
setting either limit. The default settings fit. A bad combination leaves
the replica unready. The delay lets queries finish reading an older view
while the writer replaces its objects. A missing object still fails the
read. Keep any independent object expiry policy away from these keys.

If you enable encryption, bootstrap each replica from an encrypted image
with the matching key provider. A previous plaintext replica stops on the
changed fingerprint. Even if an encrypted key reaches the resource reader,
it refuses both `e1-` and `$pool$e1-` keys without a decoder.

Leave writer settings for snapshots, admin drain, retention and reclaim
unset on replicas. Do not set `SOLID_SERVER_RECONCILE_INTERVAL_SECS`,
`SOLID_SERVER_SEED_CONFORMANCE`, `SOLID_SERVER_SEED_BENCH` or
`SOLID_SERVER_SEED_DEMO`. The seed override cannot authorize replica writes.
LWS mode and an attached ODRL gate are refused.

1. Start the writer with the shared settings and both distinct operator
   tokens. Take an online snapshot with `POST /admin/snapshot` and the
   snapshot bearer token. Keep it pinned. Copy the complete
   `<data>/snapshots/<timestamp>/` directory to a private location on the
   replica host. Protect this copy like the writer's index. The bodies
   stay in the shared store.
2. On the replica host, load the shared settings and the feed secret. For
   example, with the installed binary on the path, run

   ```sh
   export SOLID_SERVER_DATA_DIR=/srv/solid/replica-1
   export SOLID_SERVER_REPLICA_OF=https://writer.internal.example
   sparq-lws-core bootstrap-replica /srv/import/copied-snapshot
   sparq-lws-core
   ```

   Bootstrap checks the copied index, position, format, blob manifest,
   object presence and configured key provider. Like restore, it checks up to
   64 objects at once and stops on the first missing object or error.
   On Unix, bootstrap creates the data directory and `index/` with mode
   `0700`. An existing empty data directory keeps its mode. Startup warns
   if other users have access. Compaction preserves the index permissions.
   Bootstrap installs the `root-replica` role before copying graph data.
   It does not contact the writer. A partial installation cannot open as
   a writer. Retry into another empty directory. A completed replica can
   restart in place using its original settings. It refuses writer mode,
   `restore-snapshot` and `forget-snapshot`.
   On graceful shutdown it folds the local journal into the index without
   changing the applied position. On restart it pulls from that position.
3. Check `GET /readyz` before adding this host to the proxy. Repeat for
   each replica. Route resource GET, HEAD and OPTIONS and read-only
   `/sparql` queries to ready hosts. POST queries use
   `application/sparql-query` or `application/x-www-form-urlencoded`.
   Send conditional writes, all other mutations, subscriptions, channel
   connections, sync and operator traffic to the writer. Route everything
   under `/admin/` to the writer, including reads of ordinary resources.
   Replicas reject WebSocket upgrades and ignore other upgrades such as
   `h2c`. Keep probes local.
   Avoid caching protected responses or replaying an authenticated request
   at another host.

### Read guarantees and recovery

For every read the replica starts a head call **after** the request arrives.
It waits for that position on the same timeline before authentication. A
reply from a replaced ancestor triggers a fresh call. Ordinary clients send
no position token. On a continuous writer history, successive reads cannot
go backwards and a read after an acknowledged write or WAC revocation sees
that change or a later state. The writer alone orders conditional writes.
Replicas apply whole commits, including membership and parent changes.

A query first reads without holding anything back. If commits overlap two
attempts, it holds back the feed for its third. Other reads wait meanwhile.
A query that needs longer than `SOLID_SERVER_LWS_SPARQL_BARRIER_MS` gets
`503` with `Retry-After`, and the other reads continue.

Each replica allows up to 1,024 requests to wait for a writer head or
catch-up at once. When all slots are in use, another such request gets
`503` with `Retry-After` immediately. Readiness probes have 16 slots of
their own. Liveness probes and route refusals use no slots.

The feed client allows five seconds to connect and 30 seconds of inactivity
per read. A transfer can continue while data arrives. If a feed timeout
prevents catch-up, `/readyz` reports `writer feed timed out` while the
replica retries.

| Observation | Action |
| --- | --- |
| `421 Misdirected Request` | A write, subscription, channel or unsupported route reached a replica. Fix proxy routing. The replica refused it before reading the body or authenticating. |
| `503` with `Retry-After` | A fresh position could not be confirmed in time, or a required body, ACL or insert could not be read. Wait and retry. A position refusal consumes no proof. After authentication the client needs a fresh DPoP proof. A replay-store failure also refuses authentication. |
| `/livez` works but `/readyz` returns `503` | Inspect the readiness body. Temporary transport problems are retried. A feed `409` or `410`, rejected token, invalid frame or failed configuration check stops replication and leaves the directory intact. Remove the host from service. Correct settings before restarting. For lost history or a changed encryption format, bootstrap a fresh writer image in another directory. |

The same `SOLID_SERVER_CORS_ORIGINS` policy applies to the replica's
`421` and `503` replies. Browser clients from allowed origins can see the
status and read `Retry-After` on a temporary refusal.

Replicas cannot serve through a writer outage. There is no stale-read mode,
automatic promotion, writer fencing or host-loss durability guarantee.
Process recovery uses the local journal. A writer restore can lose later
acknowledged writes and requires new replicas. Never resume a suspended
copy of a former writer or roll back its memory. Notifications stay on
the writer and delivery is not guaranteed. Clients should read again on
reconnect. Immediate revocation covers indexed WAC policy. It cannot keep
external identity or policy sources synchronized.

For native Rust hosts, `EmbeddedSparqClient::open_shipping_image` verifies
the image and returns its keys. Check those objects before installation.
Open an installed directory with `EmbeddedSparqClient::open_replica` and read
`replica_history()`. Pass the serving `LdpState` to `ReplicaAccess::for_server`.
Use the resulting handle's `query_deadline()` when checking the reclaim delay.
`ReplicaAccess::apply` takes the same change gate as a local mutation.
`Lifecycle::is_replica` identifies this role. `Drain::draining()` lets
background workers stop at handoff. Expose `ServerError::BytesUnavailable`
as a retryable refusal. Use `ldp::cors::decorate_common` for refusals outside
the normal CORS layer. `EmbeddedSparqClient::compact` and `compact_graph` are safe on
either role.
A replica refuses `save`. The native binary wires these checks together.
