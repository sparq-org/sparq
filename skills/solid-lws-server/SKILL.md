---
name: solid-lws-server
description: "Run and use the experimental native `sparq-lws-core` Solid/LDP (Linked Web Storage) server: configure its environment and storage backend, make authenticated LDP and WAC requests, negotiate Turtle or profile-aware JSON-LD, and query readable resources through `/sparql` (Solid) or `/.lws/sparql` (LWS), or run the W3C LWS 1.0 protocol mode (`SOLID_SERVER_PROTOCOL=lws`). Use for the Rust LWS server and the native modes of the `@sparq-org/solid-server` development host."
license: MIT
metadata:
  version: "0.1.0"
  homepage: https://github.com/sparq-org/sparq
---

# sparq native Solid/LWS server

Use `sparq-lws-core` as an experimental native Solid/LDP server. It is not a
replacement for the supported TypeScript `prod-solid-server`, and its default
storage is ephemeral. Use `skills/javascript-wasm/SKILL.md` instead for the
separate `@sparq-org/solid-server` loopback development host.

Query entry points and structural rewrites retain VERSION announcements;
see the [version-pinned EBV rules](../sparql-query/ebv-dialects.md). Unsupported
or incompatible labels do not silently select REC 2013.

## Start from npm

`@sparq-org/solid-server` keeps its wasm Solid mode by default. Select the native
executable for LWS or for Solid with WebSocketChannel2023 notifications:

```sh
npx @sparq-org/solid-server --protocol lws --port 3000 --base-url http://127.0.0.1:3000
npx @sparq-org/solid-server --native --port 3000 --base-url http://127.0.0.1:3000
```

`--protocol` is `solid` by default and also accepts `lws`; LWS always selects the
native executable. A release that publishes the platform packages (Linux x64/arm64,
Darwin x64/arm64, Windows x64) pins them as optional dependencies at exactly the host
version; they are not on npm yet, so until then run `sparq-lws-core` directly. They
install with `ignore-scripts=true`. Runtime resolution uses installed files; a missing
package is an error naming the required package, and an installed version must
match the host. Signals reach the native child and shutdown has a deadline.

`startSolidServer({ protocol: 'lws', port, baseUrl })` and
`startSolidServer({ protocol: 'solid', native: true, port, baseUrl })` return a
handle with `child`, `exited` (a promise of `{ code, signal }`), `address()`,
`scheme` (`http` or `https`) and `closeAsync(signal = 'SIGTERM')` (also accepts
`SIGINT`). Native `signal: AbortSignal` cancels startup or stops the child after
startup. Readiness comes from the child's bound listener, including the actual
port when `port: 0` is used; provide `baseUrl` explicitly with an ephemeral port.
Default Solid mode returns the existing Node server. Native mode
uses the native authentication settings below; wasm `ownerWebid`/`oidc` options
are rejected. `--port` sets `SOLID_SERVER_BIND=127.0.0.1:<port>`;
`--base-url` sets `SOLID_SERVER_BASE_URL`. Other native environment settings are
inherited. `PSS_SPARQ_BACKEND` defaults to `memory`; use the default ephemeral
backend for local development. In the default wasm mode, the CLI closes
gracefully on the first SIGINT/SIGTERM and exits immediately on a second signal
with the corresponding signal exit status.

`SOLID_SERVER_READY_STDOUT` defaults to unset. At `1`, the native binary emits
one flushed JSON line on stdout after binding its TCP listener:
`{"event":"native-listening","address":"127.0.0.1:3000","scheme":"http"}`.
The scheme is `https` when terminating TLS. The npm launcher sets this variable
and consumes the line; native callers can use it for process supervision. Other
values leave stdout unchanged.

## Start a local server

Run the default build with the in-memory backend:

```sh
cargo run -p sparq-lws-core
```

It listens on `127.0.0.1:3000` and uses `http://localhost:3000` as its public
base URL unless configured otherwise. The default Cargo features are:

- `blob-fs`, the native filesystem `BlobStore` adapter (excluded on wasm32).
- `embedded-sparq`, which enables the in-process SPARQ engine backend.
- `sparql-endpoint`, which mounts the query-only `/sparql` route in Solid mode
  and `/.lws/sparql` in LWS mode, with a `SparqlQueryService` catalog entry.
- `authn-ssi` and `authn-openid`, two of the LWS 1.0 authorization server's
  authentication suites (§ *Run the LWS 1.0 protocol* below). `authn-saml` is off.

Use `--no-default-features` for the engine-free Solid core tier; that tier keeps
LDP and WAC but does not expose `/sparql`, and it compiles in no authentication
suite, so LWS mode offers none.

For a deployed instance, set at least:

```sh
SOLID_SERVER_BASE_URL=https://solid.example \
SOLID_SERVER_BIND=127.0.0.1:3000 \
SOLID_SERVER_TRUSTED_ISSUER=https://idp.example \
cargo run -p sparq-lws-core
```

`SOLID_SERVER_BASE_URL` must be the public base URL seen by clients and encoded in
resource IRIs. For a base with a path in LWS mode, see [native LWS request mapping](#native-lws-request-mapping).
`SOLID_SERVER_AUDIENCE` defaults to that URL. Keep
`SOLID_SERVER_ALLOW_LOOPBACK` and `SOLID_SERVER_BIDIRECTIONAL=off` for local
development or conformance work only; the normal posture requires HTTPS IdP and
WebID URLs, DPoP, and strict WebID-to-issuer verification.

Terminate TLS at a trusted reverse proxy, or set both
`SOLID_SERVER_TLS_CERT` and `SOLID_SERVER_TLS_KEY` to readable PEM paths.
Setting only one makes startup fail. See `skills/http3-server/SKILL.md` for the
default-off `http3` feature and `skills/helm-deploy/SKILL.md` for Kubernetes.

## Browser clients

Both protocol modes reflect any request `Origin` by default, with credentials enabled
and `Vary: Origin`. Authentication uses the `Authorization` and `DPoP` headers;
the server sets no cookies. This default supports browser apps served from arbitrary
origins.

Set `SOLID_SERVER_CORS_ORIGINS` to a comma-separated list of exact
`scheme://host[:port]` origins to restrict browser access, for example
`https://app.example,http://localhost:8080`. It is unset by default. Scheme and host
compare after ASCII lowercasing; ports compare exactly, with no default port inferred.
Use ASCII hostnames (punycode for internationalized names) and bracket IPv6 addresses.
Whitespace around entries is ignored. An empty entry, `*`, or a malformed origin
(including a path, trailing slash, user information, query, or fragment) refuses startup.
An unlisted Origin receives no `Access-Control-Allow-*` headers, including on overload
responses; `Vary: Origin` remains. Its admitted preflight still receives an empty `204`
without an allow-origin header. Actual requests are served normally: CORS controls
browser reads, while authorization controls access. Public identity-document responses
retain `Access-Control-Allow-Origin: *` for allowed origins, without
`Access-Control-Allow-Credentials`.

Embedders can parse a list with `ldp::cors::CorsPolicy::from_origins`, then set
`AppState::cors` (Solid) or `LwsConfig::cors` (LWS). `LwsConfig::from_env` reads the
environment policy too. Both overload helpers preserve completed inner CORS decisions,
including responses without CORS grants. `app::with_overload_layers(router, overload)`
uses default reflection only for responses that did not reach an inner CORS layer
(such as rate-limit, timeout, or body-limit rejections). Pass the router's policy to
`app::with_overload_layers_and_cors(router, overload, policy)` to apply it to those
responses too, or to `app::with_overload_layers_over_store(router, overload, policy,
store.lifecycle())` so that `/readyz` also reports a store that has stopped.

Browser scripts can read `Link`, `ETag`, `Location`,
`WWW-Authenticate`, `Accept-Patch`, `Allow`, `Retry-After`, and `Preference-Applied`
(the LWS linkset preference response), alongside the existing content and discovery
headers. The expose list is explicit, with no wildcard. Overload responses carry
the same CORS headers; preflights still pass rate limiting and admission control.
Preflights echo requested headers, or advertise a default set including `Depth`.
LWS data-resource reads carry `X-Content-Type-Options: nosniff`.

## Choose a data backend

For embedded directory opens, lock lifetimes, and the optional boot-time wait for
another live holder, see [native storage](references/native-storage.md).

Set `PSS_SPARQ_BACKEND` to one of:

- `memory` (default): an ephemeral in-memory test double.
- `embedded`: the default-enabled in-process engine. Set
  `SOLID_SERVER_SPARQ_DIR` for a directory-backed graph; without it the graph is
  ephemeral.
  Directory-backed mutations commit through the transaction journal; in-memory
  mutations retain the engine's atomic update path. `EmbeddedSparqClient::save(dir)`
  exports an independent snapshot to a different directory. Into the client's open
  backing directory (by file identity, including path and symlink aliases), it compacts
  the graph and reopens its journals so later writes remain durable. Repeated refused
  compactions retain pending writes for reopen. Path components created while resolving a
  save alias are removed when empty on compaction or failure. A frozen graph,
  path resolution or snapshot/compaction I/O failure, unavailable compaction (including
  a missing outside lock or poisoned transaction journal), or stopped actor returns a
  backend error. After an indeterminate commit or job panic, the actor closes its queue and
  drops pending jobs, including sends already in flight; their callers receive the stopped-actor
  error and must restart to recover. Dropping the last client joins its actor thread and drops
  its directory locks before returning. Explicit unlock prevents descriptor copies inherited
  between fork and exec from extending that lifetime. Embedded opens attempt once and refuse
  live holders immediately; see [native storage](references/native-storage.md).
  A refused compaction that leaves the graph unfrozen keeps reads and
  writes available.
- `http`: a remote SPARQ service. Build with `--features http-sparq` and set
  `SOLID_SERVER_SPARQ_ENDPOINT` to that service's `/sparql` URL. The service must
  read its own writes: a query sent after an update has completed must see what the
  update committed (one `sparq-server` does). An eventually consistent or replicated
  endpoint that can lag is not supported, because the LWS server decides what a failed
  write left behind by reading the store straight after it. Metadata upserts,
  resource graph deletes, containment edge removals, child creates, append and fold
  publication, and conditional empty-container deletes carry a nonce fence and writer
  epoch in their `WHERE`.
  A resource delete detaches its parent edge in the same update and captures the
  removed blob key in an operation receipt. Every acknowledged update is confirmed
  through its completion marker or receipt, including updates whose guard matched nothing.
  A write refused under a superseded epoch reports `Backend("fatal: writer epoch superseded")`
  after either acknowledgement or fencing. After confirmation and any receipt read,
  the client attempts to remove that operation's marker and receipt. A failed delete
  receipt read or cleanup can leave completion evidence in the index. `Store::fence` settles
  in one request and also leaves any completion evidence. Its callers determine the outcome
  from resource state. Retained markers and receipts stay in the index until separate
  index maintenance removes them. The periodic orphan-blob reconciler can reclaim
  the unreferenced bytes from a committed delete independently. An unsettled
  outcome retains its fence and any candidate blob bytes through the store and journal.
  Backend counters include completion confirmation, receipt reads and cleanup in their
  HTTP request model.

  `SparqClient::begin_epoch(&LifecycleGuard) -> Result<u64, SparqError>` raises the
  reserved `urn:x-sparq-lws:writer-epoch` record before recovery, under the service's
  lifecycle lease. HTTP checks that the guard belongs to its backend before any
  index request. `CompositeStore` and wrappers that support LWS startup forward `begin_epoch`.
  The wasm adapter's `PersistentStore` serves LDP snapshots and uses the default epoch method.
  The raise only advances the epoch and records a fresh owner nonce; startup confirms
  both the epoch and its owner, so competing starts cannot claim the same epoch.
  `sparql::update_begin_epoch(epoch, owner)` builds that raise. Every HTTP `*_fenced`
  builder takes the epoch after its nonce; the internal `fence_guard` takes
  `Option<u64>` (`None` for unfenced builders). Once the raise commits, updates
  carrying an earlier epoch have no effect and are reported as refused. In-memory
  and embedded clients return zero without I/O; HTTP clones share the active epoch. HTTP clients used without a lifecycle start use epoch
  zero while the epoch record is absent. Nonce fences still settle writes within
  one process. Reclaim bookkeeping and the separate body-insert helper are outside
  this LWS write path. The native LWS server still refuses this backend because
  `SparqClient::exclusive` provides no remote index ownership assurance.

### Native data-directory boot

`SOLID_SERVER_DATA_DIR` (default unset) selects `<data>/index` and `<data>/blobs`,
implies `PSS_SPARQ_BACKEND=embedded`, and refuses any other explicit backend or
a non-empty `SOLID_SERVER_SPARQ_DIR`.
The default native build opens the filesystem blob store after acquiring the
index lock. Builds without `embedded-sparq` refuse data-directory boot; `blob-fs` is required
when no object URL is configured.
Without a data directory, the native binary uses in-memory blobs.

| Variable | Meaning |
|---|---|
| `SOLID_SERVER_DATA_DIR` | Data root (default unset); opens a durable embedded index and filesystem blobs unless `SOLID_SERVER_BLOB_URL` selects object storage. |
| `SOLID_SERVER_BLOB_URL` | Object backend URL (default unset); requires `blob-object` and `SOLID_SERVER_DATA_DIR`. Accepts `file://`, `s3://`, `az://`, `gs://` with the corresponding provider feature; no user information, query or fragment. Exact URL and backend are pinned in `format.json`; changes require migration. |
| `SOLID_SERVER_BLOB_OPTIONS` | JSON object of provider option names to string values (default unset, empty map); requires `SOLID_SERVER_BLOB_URL`. Unknown keys fail startup. Credentials belong here or in provider-default discovery, never in the URL. Values are never logged or recorded in the marker. |
| `SOLID_SERVER_SPARQ_DIR` | Legacy existing index snapshot (default unset); retains the durable-index/in-memory-blob refusal. A directory-backed index opened through this path also compacts on graceful shutdown. |
| `SOLID_SERVER_WAIT_FOR_LOCK_SECS` | Non-negative integer seconds to retry the data-directory index lock (default `0`). |
| `SOLID_SERVER_DRAIN_ON_SIGTERM` | Set to `1` or `true` (also `TRUE`/`True`, whitespace ignored) to start handover on Unix SIGTERM. Default off, other values keep ordinary graceful shutdown. |
| `SOLID_SERVER_DRAIN_TOKEN` | Operator bearer token for `POST /admin/drain` (default unset, route disabled). Use a random secret of at least 32 printable ASCII characters without spaces; send it over TLS or loopback only. |
| `SOLID_SERVER_ALLOW_INCONSISTENT_DURABILITY` | `1` permits only the durable-blob/ephemeral-index mismatch (default unset). |

See [native storage](references/native-storage.md) for the `format.json` contract,
`EmbeddedSparqClient::open_or_create` / `compact` / `compact_graph`, lock ownership and shutdown.
On Unix the server creates [owner-only storage directories](references/native-storage.md#owner-only-storage-directories)
and logs a warning when an existing data directory is accessible by other users.
Journal checkpoints can upgrade the index's named-graph manifest. With the outside
lock held, graceful shutdown packs eligible small named graphs in a clean restored index.
Keep a pre-upgrade backup or save a fresh index image with the current build before
running an older binary against the data directory. See the [storage format guidance](../data-formats/named-accessors.md#durable-layout-and-journals).

For [drain and handover](references/native-storage.md#drain-and-handover), start
the compatible replacement with a positive lock wait. Send the private
origin-level `POST /admin/drain` with `Authorization: Bearer <operator-token>`
to the old instance or use opt-in SIGTERM. A 202 means accepted. Readiness
becomes 503, reconciliation stops and new mutations receive
`503 application/problem+json` with `Retry-After: 2`. Retry on the new ready
instance. See the [Kubernetes and ECS recipes](../../deploy/lws-handover.md)
and the native storage guide for the Rust `drain::Drain` API. Clients that never
finish a request cannot hold the lock beyond the [time limits](references/native-storage.md#time-limits).

Solid startup resumes interrupted blob cleanup before seeding. If a delete fails,
startup logs the error, keeps its marker and continues with the next key. Every deletion,
including orphan reconciliation, first commits an index marker and respects
snapshot pins. By default cleanup runs inline. Native integrations can call
`CompositeStore::delay_reclaims(delay, drain)` once before
`Store::finish_reclaims()` to share a timer queue with the orphan sweep.
`ReconcileReport::queued` counts delayed candidates separately from deletes.
Draining stops the worker. Recovered markers wait the full delay again.

### Native Solid read replicas

Build with the opt-in `log-shipping` feature. Follow the
[deployment and recovery guide](references/read-replicas.md). Give the writer
and each replica its own data directory. Share the object store, Redis replay
database, public base URL, encryption and authentication settings. Use
ordinary DPoP on replicas. They refuse startup with DPoP-SK enabled.
Route all of `/admin/` to the writer.
`SOLID_SERVER_SHIP_TOKEN` enables `POST /admin/ship/head` and `POST /admin/ship`
on the writer. Use at least 32 random printable ASCII characters without
spaces, distinct from the snapshot and drain credentials. Set retention with
`SOLID_SERVER_SHIP_MAX_BYTES` and `SOLID_SERVER_RECLAIM_DELAY_SECS`.

On each replica set the same feed token and `SOLID_SERVER_REPLICA_OF` to the
private writer origin. For a private certificate authority, point
`SOLID_SERVER_REPLICA_CA_FILE` at its PEM bundle on the replica.
Run `sparq-lws-core bootstrap-replica <copied-snapshot>`
once, then start the binary normally. The writer's reclaim delay must exceed
`SOLID_SERVER_REPLICA_WAIT_MS` plus the query deadline. Check `/readyz` before
routing reads. Every read checks a fresh writer head before authentication.
Replicas refuse mutations and notification channels with 421. A full
position wait queue, stalled read or unavailable object gets 503. Feed 409
or 410 means the replica needs a fresh image. This gives read-your-writes
and immediate indexed WAC revocation on a continuous history. It provides
no offline reads or failover.

### How to run the P0-9 measurement

From the repository root, select a disk-backed scratch directory and inspect its
mount before running (do not use tmpfs):

```bash
mkdir -p "$PWD/target/p09-durable"
findmnt -T "$PWD/target/p09-durable"
ulimit -n
for count in 1000 10000 100000; do
  TMPDIR="$PWD/target/p09-durable" P09_RESOURCES="$count" \
    cargo test --release -p sparq-lws-core --test durable_measure \
      durable_resource_measurement -- --ignored --exact --nocapture
done
```

`P09_RESOURCES` is a required positive resource count; `TMPDIR` is a required
absolute existing scratch directory. Each invocation uses a fresh, automatically
removed data root. Default features supply `embedded-sparq` and `blob-fs`; no
additional features are needed. The ignored test is manual and has no CI entry.
Measured binary resources are root siblings. The JSON summary reports sequential
PUT latency (nearest-rank percentiles, including the complete response), recursive regular-file
count under the actual `index/`, and replacement-process spawn to
`/readyz`. The harness measures restart after SIGKILL and again after SIGTERM compacts
the populated index. Both restart timings include index recovery with a warm OS page cache.
Setup, shutdown and verification are untimed. The harness checks every created resource's
containment under the fixture's root IRI and checks the first, middle and last resource
bodies after each restart. The largest tier also restores a clean full index, measures
its restart before and after graceful shutdown migrates its layout, and checks the
same bodies and containment. The additional results are in `restored_full_image`.
Repeat invocations for independent samples and retain JSON and machine details
outside the repository.
Check the process descriptor limit for large runs. A failed create aborts rather than reporting partial percentiles.

### Object-store blob plane

Status: **wired**. `SOLID_SERVER_BLOB_URL` selects the native-only
`sparq-lws-blob-object` backend through the default-off `sparq-lws-core/blob-object`
feature; setting a URL without that feature is a startup error. The index stays
in the data directory. LocalFileSystem is included; AWS, Azure and GCP are
separate opt-in crate features. See the [object-store reference](references/blob-object.md)
for constructors, immutable keys, streaming listings, and the reusable backend
contract suite exposed by `test-support`. The same create-only contract runs over
`InMemoryBlobStore::with_immutable_keys()` (under `test-support`), the object
adapter, and `FsBlobStore` (in the `blob-fs` tests). Legacy in-memory constructors
keep their replacement semantics.
The offline directory-copy backup and restore procedure covers only the
filesystem blob backend.

The dependency-free `sparq-lws-blob-key` crate shares `POOL_MARK`, `PREFIX`,
`parse(&str) -> Option<(&str, bool)>` (bare key and pool flag), and
`format([u8; 16], bool, bool) -> String` (random suffix, pool flag, envelope flag)
across key minting and validation in both filesystem and object backends.
The object adapter advertises no generation and rejects `delete_if_unchanged`; the
reconciler uses `BlobStore::delete` for these entries. Its `file://` backend is
for tests and development only; see the reference for local durability limits.
The native backend wrapper and periodic reconciler's shared handle forward
`list_stream`, preserving backend
streaming when the compatibility snapshot is unavailable or exceeds its limit.
A listing error aborts its current batch immediately; earlier batches may have completed.

### Running durably in a container

Mount a named volume and enable the data-directory contract:

```sh
docker run --name sparq-lws-core -p 127.0.0.1:3000:3000 \
  -v data:/data -e SOLID_SERVER_DATA_DIR=/data \
  -e SOLID_SERVER_BASE_URL=https://solid.example \
  -e SOLID_SERVER_TRUSTED_ISSUER=https://idp.example \
  ghcr.io/sparq-org/sparq-lws-core:X.Y.Z
```

The image's empty `/data` is owned by `65532:65532`; a fresh named volume
inherits that ownership. Mounting it alone keeps storage in-memory. Setting
`SOLID_SERVER_DATA_DIR=/data` opts in to the boot contract above, including
`/data/index`, `/data/blobs`, and `/data/format.json`.

The published image is built with the crate's `deploy` feature: the default set plus
`crdt-sync`, `log-shipping`, both cloud key providers and the three object-store
providers. So [object storage](references/blob-object.md),
[encryption](references/blob-encryption.md) and
[read replicas](references/read-replicas.md) need settings only, no build. With none of
their settings the server works as one built without them, except that a `POST` to one of
the three `/admin/crypt/` paths is always the encryption route's. The image leaves out
`http-sparq` and `authn-saml` (their settings stop the start), `http3`, and the library
features `odrl-authz` and `trust-graph`. To add one, build the image from the repository
root with `--build-arg CARGO_FLAGS="--features http3"`.

Building the image behind a TLS-intercepting proxy: pass
`--secret id=build_ca,src=/path/to/ca-bundle.crt` (the bundle never enters a layer),
and `--build-arg BUILD_JOBS=N` to cap cargo on a memory-limited builder.

For Helm set `server=lws`, `replicaCount=1`, `persistence.enabled=true`, and
`persistence.accessMode=ReadWriteOnce`; optionally choose `persistence.storageClass`
or `persistence.existingClaim`. The shared top-level persistence block mounts
`/data`, sets the environment variable, and uses `Recreate` for upgrades.

Use a filesystem on a **block volume** (EBS, PD, Azure Disk), never a network
filesystem (EFS, Azure Files, NFS): the index relies on file locking and fsync
semantics. Keep **one replica**; this is a single-instance index and blob store.
**Stop the server before backing up** the whole volume.

### Backup and restore

With `SOLID_SERVER_DATA_DIR`, set `SOLID_SERVER_SNAPSHOT_TOKEN` (default unset, nonempty visible ASCII without spaces) to enable `POST /admin/snapshot` at the native origin in both protocols. Other methods at that URL still reach the resource router. Send `Authorization: Bearer <token>` and save the `timestamp` string from the `201` JSON response. Stop the server before running `sparq-lws-core restore-snapshot <timestamp>` with the same storage settings. The snapshot keeps a compacted index and pins its immutable blobs on the existing backend. On an object backend its key list is stored there too, so expire a snapshot by moving its directory away **and** running `sparq-lws-core forget-snapshot <timestamp>` on the stopped server. For encrypted restores, `EmbeddedSparqClient::into_restore_image` keeps the saved keys for reads and the next write gets a new key. See [online snapshots](references/native-storage.md#online-snapshots) for the Rust methods, retention, bucket lifecycle and recovery checks.

An offline copy of the whole data directory covers the embedded index and the
filesystem blob backend in both Solid and LWS modes. Stop the server with SIGTERM
and wait for exit status zero: requests have drained or reached their time
limits, and shutdown compaction has completed. Then archive the **whole** data directory, including `format.json`,
`index/`, `blobs/` and the advisory lock files (harmless to copy).

Restore by unpacking into an **empty** directory and starting the server with
`SOLID_SERVER_DATA_DIR` pointing at it. Retain the public base URL and external
configuration/signing keys. Only copy a whole data directory after a clean stop.
Use the snapshot endpoint while the server is running.

With encryption enabled, the same offline procedure preserves `e1-` blobs,
wrapped keys in the index, and the major-2 `format.json` marker. Back up the local
KEK separately with restricted permissions and restore it before starting with
`crypt` and `SOLID_SERVER_CRYPT_PROVIDER=local`. Retain the protocol and pod scope;
provider `none` refuses a major-2 restore. The archive does not contain an external KEK.

Archive the whole directory rather than picking files: a crash can leave
unreferenced blob files until the reconciler runs, and they belong in the copy.

In a container or Kubernetes, stop the container or scale the workload to zero,
wait for clean exit and volume detachment, then snapshot the detached volume.
See the [offline backup and restore procedure](references/native-storage.md#backup-and-restore)
for commands, refusal cases, deployment references and recovery limits.

With `SOLID_SERVER_BLOB_URL`, the backend record points to a separately configured
object namespace. A data-directory copy does not guarantee a complete backup,
including for a `file://` URL. Back up and restore those bytes while the server
is stopped, preserving blob keys and the exact URL recorded in `format.json`.
Changing that backend or URL requires migration.

### Stored inserts

Insert-only PATCH without Read refuses every `If-Match` or `If-None-Match` header,
including `*`, with the caller's usual denial before looking up the target.
A container IRI is also refused without Read (`403` for an authenticated caller,
`401` for an anonymous caller), whether or not it exists.

`ResourceMeta::append_seq` identifies a document snapshot's last published insert
(default `0` for old index rows). Insert records use the same field for their immutable
predecessor, and the internal directory uses it as an allocation high-water mark.
This preserves earlier snapshots and branches correctly when a held version is put back.

The metadata mapping persists `pss:appendSeq`. Retained public metadata builders
seed zero; internal helpers preserve complete metadata snapshots. The unused
metadata-only `bump_append` API and its Update builder have been removed.

`Store::append(iri, ntriples: Bytes)` stores request-derived N-Triples insert lines;
its default refuses. `CompositeStore` checks only the target's index row, stores a
fresh blob, then calls `SparqClient::publish_append(iri, key, blob_key)`. This new
primitive atomically publishes the insert record and directory, allocates its visible
sequence and refreshes validators while the target still names `key`. Its default
refuses. Composite append uses publication rather than a preliminary metadata bump,
so a read snapshot cannot acquire an insert after its validators were issued.
If publication loses to a fold, the store calls `SparqClient::fold_successor`
with the original key and retries once with the same insert blob against the
current key. A fold records its direct predecessor in the same index transaction.
Inserts preserve that record, and replacement or deletion clears it. The default
`fold_successor` reports no known successor. Other publication races return a
retryable resource-change error.
HTTP append and fold publication uses both the nonce fence and the active writer
epoch, with confirmation through a unique receipt under the same serial-update
backend assumption as reclamation. A superseded epoch is reported as refused before
classifying an absent receipt as a missing target or a changed snapshot.

Insert records live under `store::append_dir(blob_key)`. Each insert charges its own
bytes and one content slot; the zero-byte directory is bookkeeping, bounded by the
retained or reclaiming document keys, and consumes no content slot. `read` and `read_at` follow immutable
predecessor links from the snapshot's sequence and concatenate in publication order,
only for the three line-compatible types. They insert a newline when needed. Metadata
and insert bytes are fetched in bounded concurrent batches. Complete merged bodies
are cached by `(blob_key, append_seq, etag)`; a cached snapshot includes all its inserts.
Once a snapshot reaches `store::APPEND_FOLD_THRESHOLD`, a reader stores its merged
bytes under a fresh key and uses `SparqClient::fold_appends` to compare the complete
snapshot and atomically switch the key and clear the sequence. Validators and bytes
stay the same. The native index locks serialize the comparison and publication; HTTP
uses a fenced Update and unique receipt. A concurrent change cancels the fold.
Scoped storage reads insert bytes and writes folded bytes in the original pod;
retained version and trash records keep that same pod when folded, and their
catalog metadata follows the new pointer in the same index transaction.
The old directory is reclaimed when no live record, version or hold names its key.
The first uncached read assembles the chain; a successful fold lets later reads use
the folded base. Folding is best effort. A full shared quota can defer it. An
index refusal or a lost snapshot comparison briefly defers another attempt
for that resource and snapshot while reads continue to serve the merged bytes.

Individual inserts do not create history versions, even with version retention
enabled. A fold changes storage layout only and also creates no history version.
A later full replacement retains the then-current merged snapshot when versions are
enabled. Replacements mint a new key and hide the old inserts;
`reinstate` restores held metadata and its insert chain. `restore` copies already-merged
bytes to a fresh key and resets its sequence.

Reclamation removes a retired key's directory, records and blobs; interrupted reclaim
work is retried at startup. Orphan reconciliation also claims and removes the insert
records when it discovers document bytes left after a stop before reclaim began.
Bytes pinned by a retained snapshot stay, while the insert records and any later
inserts are still removed.
Its report counts base-blob candidates; linked insert cleanup is part of that candidate.
`SparqClient::begin_reclaim_with_appends` returns `(claimed, has_append_directory)`
in the existing reclaim step. The native clients and HTTP confirmation include that
observation, so ordinary reads and writes with no appends retain their backend counts.
Its default conservatively requests a directory check after a successful claim.

### Child record replacement

`Store::create_in_container_if_absent(container, child, body, content_type)`
publishes a new child and its containment edge through
`SparqClient::create_child_if_absent(container, child, meta)`. Both return
`true` on creation and `false` on an occupied child. The parent must exist.
The trait defaults refuse, so storage adapters must implement or delegate the
operation. The HTTP client fences the update and confirms a nonce-scoped receipt
that records creation, an occupied child, or a missing parent at update time.
The wasm snapshot adapter journals successful creations with its existing
child-create record.

`SparqClient::replace_child(container, child, meta)` commits the child record and
containment together, reporting the previous metadata when supported. The in-memory
and embedded clients return it in the same index operation. The default calls
`create_child` without reading the previous record and returns `None`; clients without
an override, such as the remote HTTP client, leave any superseded blob key to the
reconciler.
`CompositeStore` uses this for contained creates, restores and reinstatements,
reclaiming replaced bytes through the existing hold-aware path. A settled failed
write also attempts to reclaim its unreferenced candidate; a committed reference
or hold preserves it. Unsettled writes retain their bytes until their outcome is
settled. Reclamation remains best effort when a backend fails.

### Filesystem blobs in library integrations

The default-on native `blob-fs` feature implements `BlobStore` for
`store::blob_fs::FsBlobStore`, re-exported from the std-only
[`sparq-lws-blob-fs`](../../crates/sparq-lws-blob-fs/README.md) crate. It is absent
on wasm32 and with `--no-default-features`. Acquire the exclusive data-directory
lock before `FsBlobStore::open(root)` and retain it through all handles and pending
operations: open sweeps `tmp/`. The caller must control this directory.

Construct `CompositeStore::new(index, blobs)` with that store. The standalone API
is synchronous; qualify async calls as `BlobStore::get(&blobs, key).await` so they
use the blocking pool. Keys must match `($pool$)?(b1|e1)-[0-9a-f]{32}` and never be
rewritten or reused, even after deletion; composite writes mint opaque keys with
no resource IRI embedded. Existing keys fail. The filesystem must support hard
links and directory sync. Fan-out initialization is synced on first use per open
store and shared across clones; reopening clears that record. The standalone
`exists` checks for a readable regular file. Like `get` and `stat`, it rejects
non-files and symbolic links at the blob key. Opening fails if a regular file
occupies a required directory.
`list()` returns `Listing { blobs, foreign }`, excluding `tmp/`. Invalid names,
misplaced keys and non-files are reported as foreign entries. The async adapter
warns once per listing and returns the valid blobs, so foreign entries do not
stop reconciliation. Filesystem I/O errors still propagate. Blobs report
`Some(file mtime)` with `generation = None`; reconciliation deletes unconditionally
under the unique-key contract. `delete_if_unchanged` returns an error without a generation
witness. See the crate README for layout and sync semantics. The native binary
uses this store for `SOLID_SERVER_DATA_DIR` boot (above).

The seed variables are test-only:

- `SOLID_SERVER_SEED_CONFORMANCE=1` provisions conformance fixtures.
- `SOLID_SERVER_SEED_DEMO=1` provisions a shared public demo playground.
- `SOLID_SERVER_SEED_BENCH=1` provisions benchmark fixtures.

They are refused on non-memory backends unless
`SOLID_SERVER_ALLOW_SEED_NONMEMORY=1` is explicitly set. Use that escape hatch
only for an ephemeral test instance.

## Encryption at rest

Use the published image, or build the native server with
`cargo build -p sparq-lws-core --features crypt`, and set
`SOLID_SERVER_CRYPT_PROVIDER=local` to enable the encryption decorator
`store::blob_crypt::EncryptingBlobStore` over the P1-1
[envelope and key-provider API](../../crates/sparq-lws-crypt/README.md).
`BlobStore::put_scoped(&BlobScope, key, body)` defaults to `put` for ordinary
backends; `CompositeStore` uses it for every body write. The decorator refuses
plain `put`. `BlobStore::get_scoped(&BlobScope, key)` defaults to `get` for ordinary
backends; resource reads use it to require the authenticated DEK pod to match the
resource pod. Unscoped `get` opens by blob key and the record's context; callers
reading a resource use `get_scoped` to supply its pod.
`BlobStore::requires_envelope()` defaults to `false`; encryption
returns `true`, so body writes mint `e1-` keys (after any `$pool$` marker).
The shared `sparq-lws-blob-key::parse` grammar accepts
`($pool$)?(b1|e1)-[0-9a-f]{32}` for both filesystem and object backends.
`format(suffix, pooled, envelope)` selects `e1-` when its final boolean is true,
otherwise `b1-`; callers provide the suffix bytes.
The encryption decorator requires these marked keys for `put_scoped`.
Transparent decorators must forward this requirement and scoped reads and writes.
Body-cache entries retain that pod; a different pod refuses the read
and evicts the entry. Each DEK-cache insert sweeps expired entries. Completed
failed lookups release idle cache slots while queued callers share their result.
Parsed ACL reuse requires the current blob pointer as well as its ETag in both
sequential and planned authorization. A new pointer is read through the store.
`BlobScopePolicy` selects the storage root for LWS, the first path
segment for Solid, or a fixed Solid identity. Wrapped keys and conservative
seal reservations live in reserved index records, outside HTTP resources.
Native LWS assembly uses its configured storage URL, including any path prefix.
Library callers with such a prefix select `BlobScopePolicy::LwsStorage(BlobScope(root))`
before `encrypt_blobs`; `BlobScopePolicy::Lws` infers an origin root.
Resource read plans refuse this namespace in both target and ACL-candidate
positions. With native `crypt,blob-fs`, the decorator encrypts bytes before the
filesystem adapter publishes them; its default scoped methods store and read
those supplied bytes. Reopen the index and blobs with the same KEK to read
existing bodies; plaintext-derived ETags are preserved.
Queued requests share a key-provider result, including a failed unwrap or initial
generation. A later independent request can retry after a failed call.

| Variable | Default | Effect |
|---|---|---|
| `SOLID_SERVER_CRYPT_PROVIDER` | `none` | `none` keeps plaintext writes. `local` requires the default-off native `crypt` feature, `aws-kms` requires `crypt-aws-kms`, `azure-kv` requires `crypt-azure-kv`. A provider this binary was not built with aborts the boot and names the missing feature. |
| `SOLID_SERVER_CRYPT_LOCAL_KEK_FILE` | unset | Required for `local`: a regular file of exactly 32 raw bytes, with no group/other permissions (for example `0600`). |
| `SOLID_SERVER_CRYPT_LOCAL_PREVIOUS_KEK_FILE` | unset | Optional unwrap-only local KEK during rotation. Same file requirements as the active KEK. |
| `SOLID_SERVER_CRYPT_AWS_KMS_KEY_ID` | unset | Required for `aws-kms`: the key ARN (recommended), key id or alias. Recorded in each wrapped key, so the spelling must stay stable; pointing an alias at a new key makes every existing data key fail with `wrong KEK`. |
| `SOLID_SERVER_CRYPT_AWS_KMS_PREVIOUS_KEY_ID` | unset | Optional: the key being replaced, spelled as before, while moving to another key in the same region. |
| `SOLID_SERVER_CRYPT_AWS_KMS_REGION` | from the key ARN | Signing region. Required when the key id is not an ARN. |
| `SOLID_SERVER_CRYPT_AWS_KMS_ENDPOINT` | regional KMS endpoint | `https://<host>[:port]` override for a VPC interface endpoint, a partition outside `amazonaws.com` such as `aws-cn`, or a local test endpoint (`http` only for loopback). Anything else aborts the boot. |
| `SOLID_SERVER_CRYPT_AZURE_KEY_URL` | unset | Required for `azure-kv`: `https://<vault-host>/keys/<name>`, optionally versioned. Only the vault host and key name are pinned; the exact version comes from the vault. Public Azure cloud only. |
| `SOLID_SERVER_CRYPT_AZURE_PREVIOUS_KEY_URL` | unset | Optional: the key being replaced, in the same form, while moving to another key, vault or Managed HSM. |
| `SOLID_SERVER_CRYPT_AZURE_WRAP_ALG` | `RSA-OAEP-256` | `RSA-OAEP-256` or `A256KW` (Managed HSM). Only `A256KW` authenticates wrapped keys; see the threat model below. Any other value aborts the boot. |
| `SOLID_SERVER_CRYPT_DEK_TTL_SECS` | `600` | Non-negative integer seconds for every unwrapped DEK, including the current write key. `0` expires immediately; expiry re-unwraps and skips the unused reservation. |
| `SOLID_SERVER_CRYPT_POD_SCOPE` | unset | Non-empty fixed Solid pod identity, otherwise the first path segment. LWS and subscription pools use the storage root and ignore this override. |
| `SOLID_SERVER_SPARQ_WAL_COMPACT_BYTES` | `268435456` (256 MiB) | Integer bytes across all index WALs that start a compaction while the server runs, with or without encryption. A directory-backed embedded server checks once per minute and folds single graphs, the largest log first, until the logs are under half of the value. Requests are served between two graphs. `0` runs no check. Shutdown and online snapshots always rewrite the whole index. A fold needs free space for a second copy of that graph and otherwise leaves the graph's log and warns. See [durability and shutdown](references/native-storage.md#durability-and-shutdown). |

Each provider reads only its own key variables. `aws-kms` signs `GenerateDataKey`/`Decrypt`
(and `ReEncrypt` for a rewrap from the previous key) with SigV4 under a KMS `EncryptionContext` of `{pod, scheme}`, taking the workload
identity's credentials from `AWS_ACCESS_KEY_ID`/`AWS_SECRET_ACCESS_KEY` or the ECS /
EKS Pod Identity container credential endpoint; instance-metadata and web-identity
credentials are not implemented. `azure-kv` calls `wrapKey`/`unwrapKey` with a managed
identity (`IDENTITY_ENDPOINT`/`IDENTITY_HEADER`, else instance metadata, with
a non-empty `AZURE_CLIENT_ID` selecting a user-assigned identity, which App Service and
Container Apps require for one); because those operations take no
additional authenticated data, the server seals a commitment to the pod and scheme inside
the wrapped block and refuses a data key it issued when presented under another pod's
context. Both providers hold the configured key reference in every wrapped-key record and refuse a record
naming neither that key nor the previous one before contacting the service. `deploy/aws/crypt-kms-*.json` and
`deploy/azure/crypt-key-vault-access.bicep` grant those operations to the workload identity;
their READMEs say which other principals could still obtain them.
A token file named by `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE` is read again on every
credential fetch, so rotation needs no restart. When no key record exists yet, a cloud
provider must wrap and unwrap a throwaway key before anything is written: a wrong key,
endpoint or grant refuses the boot and leaves the directory readable by provider `none`.
A refused call logs a warning with the HTTP status and the service's error code. Throttling,
server errors and lost connections are tried again a few times within a fixed time limit;
an authentication, permission or wrong-key answer fails at once.
Native boot constructs one decorator per exclusive index, before sharing it with
the router and reconciler. Boot checks every record's provider and KEK
identity against the configuration, then unwraps the newest record. `local` also
unwraps every current DEK; a cloud provider does not, so startup needs one unwrap
call however many pods there are. Other DEKs unwrap on first
use through the same TTL cache and single-flight. A wrapped record naming an
unconfigured KEK fails startup with `WrongKek` (reported as `wrong KEK`).
The protocol's fixed wrapping-context `scheme` is `solid` or `lws`.

The native `crypt` build reserves three admin POST paths. They require an
authenticated caller with Write on the storage root (Modify in LWS).
Use `/admin/crypt/rotate-dek?pod=…` for future writes and
`/admin/crypt/reencrypt?pod=…` for a background pass over legacy and retired-key
bodies. Supply the URL-encoded exact pod identity, including its trailing slash
for a URL root. A Solid base of `https://pods.example/tenant/solid` uses
`https://pods.example/tenant/` unless a fixed scope is configured.
The pass retries concurrent snapshot changes and reports incomplete migration
if writes keep winning, a hold or a retained online snapshot keeps a plaintext body
or cleanup fails. The server log names the pod when a pass starts and when it ends
as complete or incomplete. Both per-pod calls return 404 for a pod
with [no stored data](references/blob-encryption.md#rotation-and-recovery). Native Solid startup on an exclusive
index and each pass retry pending reclaims even with history off. Startup limits
the time it spends on them.
To move to another KEK, restart with the new key and the provider's previous-key
setting, POST `/admin/crypt/rewrap`, then remove the previous setting once it has succeeded.
KMS key rotation needs none of this. A new Azure key version needs only the POST.
Keep the old KEK for older backups and retained online snapshots. See the [rotation procedure](references/blob-encryption.md#rotation-and-recovery)
for retry behavior, holds and the Rust maintenance API.

Opening a data directory with encryption atomically changes `format.json` to
`"blobs":{"major":2,"encryption":"envelope-v1"}`. This is a **one-way major
bump**: older binaries reject it, and provider `none` refuses to open it.
Online snapshots taken before it cannot be restored afterwards.
Existing plaintext remains readable; subsequent writes are encrypted.
Bodies written with encryption enabled must be envelopes; non-envelope bytes
for them are refused, including after restart.
**Back up the KEK independently with the index and blobs: losing the KEK makes
encrypted data unrecoverable.** Legacy plaintext beginning with `SQLB` is treated
as an envelope and fails closed; it is never retried as plaintext.
See the [encryption reference](references/blob-encryption.md) for the on-disk
contract. The wasm graph excludes this feature.

Reinstate restores a held record only to its original resource, with or without
`crypt`. Holds record that IRI in their internal directory metadata. Older holds
without a recorded original IRI fail with a storage error when reinstated;
they remain available for release.

**Network lockdown.** No operator route returns resource bytes or index rows, an
operator token opens no resource or query endpoint, and `/sparql` and
`/.lws/sparql` answer only from resources the caller may read. The deployment
supplies the rest: keep `/admin/*` off the public listener, let only the server's
identity reach the data volume, bucket and key, and turn on audit logging.
Follow the [lockdown guide](../../deploy/lws-network-lockdown.md), which has an S3 bucket
policy to start from.

Blob encryption protects lost/stolen volumes and snapshots, cloud/backup
operators with byte-plane access and no KMS grant, and storage admins without
the KEK. Someone who can write the index can replace a wrapped-key record: `local`,
`aws-kms` and `azure-kv` with `A256KW` refuse one they did not wrap, but `azure-kv` with
the default `RSA-OAEP-256` accepts one made with the RSA public key, so such a writer could
choose the key for a pod's new bodies. It does not protect a root admin dumping process memory or reading the
mmap'd index on the running host (P3 scope). The sparq index directory holds the
RDF graph in plaintext on disk; P1 requires a CMK-encrypted block volume
(EBS/Azure Disk/dm-crypt). Application-level index encryption is research
([#2567](https://github.com/sparq-org/sparq/issues/2567)).
Full replacements derive ETags from plaintext, so equal bodies of the same type can share tags across pods. Stored inserts use fresh opaque
ETags, so equal bodies need not have equal tags.

## Authenticate requests

Except for public reads and discovery/health routes, requests pass through
Solid-OIDC access-token verification and DPoP proof verification, then WAC (or, in a build with
the default-off `acp` feature and `SOLID_SERVER_ACCESS_CONTROL=acp`, Access Control Policy: see
[access-control-policy.md](references/access-control-policy.md)).
Supply both headers:

```text
Authorization: DPoP ACCESS_TOKEN
DPoP: FRESH_REQUEST_BOUND_PROOF
```

Generate the DPoP proof for the exact HTTP method and target URI. Reusing a
proof fails because its `jti` is replay-protected. A valid token proves identity
but does not bypass WAC; the applicable resource or inherited container ACL
must grant the requested `acl:Read`, `acl:Write`, `acl:Append`, or
`acl:Control` mode. An N3 `PATCH` with a `solid:where` or `solid:deletes` reads the target, so
it needs `acl:Read` too (`acl:Control` for an `.acl`). The patch must have the type
`solid:InsertDeletePatch`; without it the answer is `422`. A `PUT`'s or `PATCH`'s response carries
the new `ETag` only to a writer that may read the target. An insert-only `PATCH` by a writer
without `acl:Read` stores N-Triples lines beside the document, without reading or rewriting
its bytes. Readers see those lines in its Turtle, N-Triples or N-Quads representation,
with a newline between the original bytes and the inserts when needed. The response is
`204`, with no `Location` or `ETag`, whether it appended to an existing document or created
one. Container IRIs are refused from their trailing slash alone. Other stored types
(including JSON-LD and non-RDF types) remain refused (`403` for an authenticated writer),
using the index's type alone: accepting lines that no representation shows would lose the
inserted data. Creating a missing target also needs
`acl:Append` on its container; appending to an existing document does not. If a
concurrent writer creates the target first, the PATCH retries the insert against
that document. CTH
`web-access-control/protected-operation/write-access-bob.feature`, "Bob can PATCH rdf no A",
pins the latter behavior. A full store still answers `507` against the shared ceilings. A
reader's `PATCH` reads the document by the same stored type, keeps that type, and leaves an
N-Quads document's named graphs as stored: a `PATCH` changes the default graph. Blank nodes a
`PATCH` inserts are always new ones. Deleting a container also needs `acl:Read` on it
(whether it may go depends on what it holds). A `POST` names its member
with the slug and a random suffix, so the name says nothing of what else was created.

A rule may name its subject with `acl:agent`, `acl:agentClass foaf:Agent` (public)
or `acl:AuthenticatedAgent`, or `acl:agentGroup`. A group grant resolves only when
the group document — the group IRI without its fragment — is stored **on this pod**
and lists the requester as `<group> vcard:hasMember <webid>`. Everything else is
fail-closed and grants nothing: an anonymous request, a group document that is
missing, malformed or silent about the requester, and a group IRI on another origin
(the server resolves membership from its own storage and makes no outbound fetch).
A group grant is per-requester, so it never appears in the `public=` audience of
`WAC-Allow`.

WAC also covers notification subscriptions: a `POST` to the
`WebSocketChannel2023` subscription service needs `acl:Read` on the topic
(`acl:Control` when the topic is an `.acl`), and the WebSocket receive endpoint
re-checks that same mode for the subscriber when the socket connects and again
before every notification it sends — so a revoked grant is not replayable through
an already-issued `receiveFrom` URL. Notifications follow the subscriber's current
access: one it may no longer read is dropped (not sent, and it neither closes the
socket nor decides a lag close, `1011`), and an access timer (every 30 seconds)
closes the socket within two periods of losing Read: `1008` for a confirmed
denial, or `1011` if the timer check is undecided. Each check has at most one
period; a slower check counts as undecided and the client must resubscribe. Sending
a notification or close frame has one further period at most before the connection ends.
A due tick takes priority over inbound frames and queued notifications and
pre-empts a running notification or lag check, noting it as missed. A reader
whose notification check spans a tick gets a reconcile close; a dropped lag
check also gets a reconcile close (`RECONCILE`, rather than `OVERFLOW`). A tick that
becomes ready while a finished but unpolled Event decision waits drops that decision,
and the reader gets `RECONCILE`. The
timing of a revocation close follows the timer, even while the client floods frames. A check that cannot
be made (a backend fault) is no denial: on the timer it closes the socket
(`1011`); a notification whose check cannot be made is dropped. A dropped
notification (whichever check dropped it) is noted, and from then on the next
point where the subscriber may read the topic, a notification or a tick, closes
the socket (`1011`, "reconnect and reconcile") instead of delivering, so nothing
is delivered after a gap without saying so, also when read access came back
before the timer ticked; a subscriber that may not read the topic at that point
gets the revocation close and is never told. A `Delete` is decided by the rules in
force when the resource went, since its own rules go with it: a subscriber who could
read it only through them receives the notification, and the timer then closes
its socket (`1008`) unless the inherited rules let it read; if the timer is due first,
the close is all it gets. A subscriber those rules
left out receives nothing but the revocation close, even where the inherited rules
would let it in, unless an earlier change or the timer was still being checked when the
resource went: that check uses the inherited rules. Only the resource is announced, not
the `.acl` that goes with it. Residual: a subscriber whose read
access is revoked and restored between two ticks learns, from that reconcile
close, that the topic changed while it could not read it (not what changed). A
socket closes when the client
closes it, on the revocation close (`1008`), or on a `1011`: a backlog overflow,
a timer check that cannot be made, or a reconcile after a dropped notification.
`NotificationMetrics` counts overflow closes and their skipped events only after confirmed
read access. This includes `RECONCILE` after a lag check preempted by a tick that confirms
read access; a completed denied or undecided lag check does not count toward either counter.
A `REVOKED` or undecided timer close does not count toward either overflow counter.
Pings are answered while a check is in progress. The receive token gates
connecting only: its 5-minute window is for connecting and reconnecting, and a
socket opened within it stays open until one of those closes. A token has at most
one socket open at a time: a connect while a socket it opened is still open is
refused with the same `401` as an invalid token, and it reconnects once that
socket has closed (a client whose previous socket the server has not yet seen
close subscribes again). A token that has expired never connects again, even when
its `receiveFrom` URL is used again in the same process, so a client told to
reconnect after the window subscribes again (the old URL answers `401`). Whoever
holds a `receiveFrom` URL within its window can hold one socket open for as long
as the subscriber may read the topic. With the `odrl-authz` gate attached, its deny
applies here exactly as it does to `GET`.
Lacking the mode returns `403`, whether or not the topic exists. A topic outside this
server's storage root is refused with `400` before the WAC gate runs. A topic on it is taken
in one canonical form, the IRI `parse_target` gives its path (query and fragment dropped), for
the WAC check, the receive token and the notifications alike; a topic with none — a linkset
record (`X.meta`, in any case), anything under `/.lws/`, a dot segment (%-decoded or between
backslashes too) — gets the same `403` as a topic the caller may not read. (A resource stored
under an encoded dot segment before writes refused one can still be read and deleted, but not
subscribed to over WebSocket. LWS webhook subscriptions, below, decide a topic by Read on its
stored key as given, so such a resource can be subscribed to there by whoever may read it.)

## Serve provider WebIDs off the pod (optional)

`SOLID_SERVER_IDENTITY_ENABLE=1` is **off by default**. When set, the server serves
provider-issued WebID documents from a separate identity host — `id.<base authority>`
unless `SOLID_SERVER_IDENTITY_HOST` overrides it — with WebIDs of the form
`https://<identity-host>/<handle>#me`. Those documents answer `GET` and `HEAD` only, are
publicly readable, and carry no `.acl` link.

Enable this when you do not want the Solid-OIDC trust root inside the pod. A WebID
document tells every resource server which issuers may mint tokens for that WebID, so an
in-pod, owner-writable, WAC-governed WebID is one over-broad `acl:default` grant away from
letting someone else's grant rewrite that trust root.

Two consequences to design around:

- The reserved `/.identity/**` path is refused with `404` on the LDP surface for every
  method, **whether or not the flag is set**. You cannot create, read, or write an ACL for
  anything under it. That is deliberate, not a gap.
- With the flag on, the conformance seed mints identity-host WebIDs whose documents hold
  the `solid:oidcIssuer` and `pim:storage` statements, and demotes the in-pod
  `/{u}/profile/card` to a user-editable profile that carries neither. Read identity from
  the WebID document, not from the in-pod card.

## Use the LDP surface

Use ordinary HTTP methods against resource IRIs:

```sh
# Read an RDF resource.
curl -H 'Accept: text/turtle' https://solid.example/alice/profile/card

# Replace or create a resource. Add fresh Authorization and DPoP headers.
curl -X PUT \
  -H 'Authorization: DPoP ACCESS_TOKEN' \
  -H 'DPoP: FRESH_REQUEST_BOUND_PROOF' \
  -H 'Content-Type: text/turtle' \
  --data-binary '<#me> <http://xmlns.com/foaf/0.1/name> "Alice" .' \
  https://solid.example/alice/profile/card

# Create a child below a container; use the returned Location.
curl -i -X POST \
  -H 'Authorization: DPoP ACCESS_TOKEN' \
  -H 'DPoP: FRESH_REQUEST_BOUND_PROOF' \
  -H 'Content-Type: text/turtle' \
  -H 'Slug: note' \
  --data-binary '<#it> <http://purl.org/dc/terms/title> "Note" .' \
  https://solid.example/alice/
```

`GET` and `HEAD` read resources. `PUT` creates or replaces, `POST` mints a
collision-resistant child IRI below a container, `PATCH` accepts supported
Solid/SPARQL patch forms, and `DELETE` removes a resource or an empty
container. Use `If-Match`, `If-None-Match` and `If-Unmodified-Since` for
conditional mutations. One server process runs one LDP mutation at a time, from its
precondition check to its commit, with or without the `sparql-endpoint` feature. With the
embedded index, of two overlapping writes that name the same tag one succeeds and the other
gets `412`. Processes that share an index do not exclude each other. A concrete tag in `If-Match` or `If-None-Match`
requires the target's read permission (`Control` for an ACL document).
LDP PUT, POST and DELETE exempt bare `*`: writers without Read can use
`If-None-Match: *` to create without overwriting, or `If-Match: *` to require
an existing target. Insert-only PATCH without Read refuses either header,
including `*`, before any target lookup. Unconditional LDP PUT and DELETE already
disclose existence through their status codes.
`If-Unmodified-Since` is ignored when `If-Match` is
present, when the date is not one valid HTTP-date (IMF-fixdate, RFC 850 or
asctime; a date sent on several header lines is none), and for containers, whose
listing can change without moving their recorded time. `If-Modified-Since` on a
read accepts the same three forms. A `GET` or `HEAD` evaluates `If-Match` and
`If-Unmodified-Since` too, before `If-None-Match`, and answers `412` when they
fail; on a read `If-Match` must name the tag of the representation selected,
not another format's. An entity-tag list may span several header lines; one that
is not the RFC 9110 grammar (only space and tab may surround a tag) names no tag,
so it fails `If-Match` and never triggers `If-None-Match`. A `Range` applies only
while `If-Range`, when sent on one header line, is the strong `ETag` of the
representation selected; otherwise the whole body is served. As with a concrete
ETag validator, a writer without Read on the target is refused rather than told
the outcome.
On the Solid surface, `DELETE` of a document or an empty container also deletes its own access
rules, the `.acl` document named after it ([under ACP](references/access-control-policy.md) its
`.acr`), in the same index update. The document of the system that is not in force stays. A resource created at that
name later starts from the rules it inherits. With trash enabled a document's rules wait with
its entry instead ([history](references/history.md#access-rules-of-a-document)). The rules are
not a member of their container, so they never keep it from being empty. `DELETE` of the
storage root answers `405`, and its `Allow` header leaves `DELETE` out. On the LWS surface a document named `x.acl` is an ordinary resource,
and deleting `x` leaves it alone.

Rules may also be stored before their resource exists, and then apply to whatever is created
at that name. Deleting a container does not remove such rules for an absent name inside it:
`/box/a.acl` outlives `/box/` when `/box/a` does not exist. This query over the index lists rules whose resource is absent, for an operator to
review. It changes nothing, and the server never deletes such rules by itself:

```sparql
PREFIX pss: <urn:pss:index#>
SELECT ?rules WHERE {
  GRAPH ?rules { pss:record pss:contentType ?type }
  FILTER (STRSTARTS(STR(?rules), "http") && STRENDS(STR(?rules), ".acl"))
  BIND (IRI(REPLACE(STR(?rules), "[.]acl$", "")) AS ?resource)
  FILTER NOT EXISTS { GRAPH ?resource { pss:record pss:contentType ?any } }
}
```

For the embedded index, run it with `sparq-cli query-mmap <dir>/index` on an online snapshot
(`snapshots/<id>`); for a remote index, send it to that endpoint. Delete unwanted rules with
`DELETE <resource>.acl`, which needs `acl:Control` under those rules, or replace them first. Rules of
a document that an earlier version moved to the trash are listed too: they stayed in place, and
the document needs them when it is restored.

Container reads include generated `ldp:contains` triples. A container's `ETag`
covers its own record and its membership: a tag read in any format is a valid
`If-Match` for the container until it or its membership changes. Creating a
container returns its current tag; replacing one returns no `ETag`. Generated
and re-serialised representations list children in IRI order and label blank
nodes `_:b0`, `_:b1`, … by position, so one state always reads back as the
same bytes.

Use a trailing slash for containers. A resource and container cannot coexist at
slash-equivalent paths. ACL resources use the sibling `.acl` convention and
are themselves protected by `acl:Control`. A create follows the wider rule `sparq-solid`
applies, `is_control_document_name` (shared through the dependency-free `sparq-control-name`
crate): `.acl` and `.acr`, in any case, percent-encoded, or with trailing slashes or dots. A
`POST` whose `Slug` reads as one is refused for everyone. A `PUT` or `PATCH` to such a name, a
missing ancestor container of such a name, and a restore from trash to one need `acl:Control`; for
every spelling but `.acl` that is in addition to the mode the operation needs on any name. Under
WAC, only `.acl` itself governs access: what is stored under the other names is read and deleted
as an ordinary resource. (Under [Access Control Policy](references/access-control-policy.md) it is
`.acr` that governs, and `.acr` and `.acl` both need Control for every operation.) `WAC-Allow` leaves `write` (and, on a document, `append`) out for a caller who may
not `PUT` such a name, although a holder of `acl:Write` may still delete it. A name ending in `.meta` (any case, %-decoded too)
is where the LWS surface keeps a resource's linkset record, so the LDP surface answers `404` for
it on every method a request is routed for (a CORS preflight is answered before routing),
whichever surfaces are enabled. A container of that name (`X.meta/`) and what lies under it are
ordinary resources: a stored record never lists as a member, conflicts with that container or
serves as a group document, and a container whose only members are such records is empty. So
is any path under `/.lws/` below the storage root, where the LWS surface keeps its grants, access
requests and subscriptions (a `.lws` segment deeper down is an ordinary name). A path with an empty segment inside it (`/a//b`), or a raw dot segment (`.` or `..`), is a `400`; an encoded separator (`%2F`) is part of a name; a `PUT`, `PATCH` or `POST` (a `POST`'s container included) naming a dot segment a URL normaliser could resolve away (%-decoded, `%2E%2E`, between raw backslashes, `..\x`, or between a decoded slash or backslash, `..%2Fx`; `a%2Fb` holds none) is a `400` (a doubly encoded dot, `%252E`, is decoded once only, as by standard normalisers, and is a name), while what is stored under such a name from before can still be read and deleted; leading and trailing repeated slashes are kept as part of the name, so what is stored under such a name can be read and deleted, but a `PUT`, `PATCH` or `POST` naming one (a `POST`'s container included) is a `400`, decided on the name before anything is authorized or looked up.

## Negotiate RDF representations

Request Turtle, JSON-LD, N-Triples or N-Quads:

```sh
curl -H 'Accept: text/turtle' https://solid.example/alice/profile/card
curl -H 'Accept: application/ld+json' https://solid.example/alice/profile/card
curl -H 'Accept: application/n-triples' https://solid.example/alice/profile/card
```

The server reads UTF-8 JSON-LD with `sparq-jsonld`, resolving relative IRIs against
the resource IRI and refusing remote contexts. Only default-graph triples enter
the resource. Nested nodes can precede their links in re-serialised output. An object with
the same key twice is a `400`. A stored access control document that does not parse grants
nothing, and the server's log names it once.

A JSON-LD body whose arrays and objects nest more than about 125 levels deep, or whose
`@context` chains term definitions more than about 125 long (or holds an array of more than 128
entries), is a `400`, on every write path and in the wasm build alike. So is a body in any RDF
format that would expand to far more text than was sent (one long prefix, base, `@vocab` or subject used
many times), or that nests RDF 1.2 triple terms more than 128 deep. An N3 or SPARQL Update `PATCH` that does either is refused like any other invalid patch. So
(`422`) is one whose `solid:where` takes too much searching for the size of the document and the
patch, or whose variables copy far more text than the document holds. On a SPARQL Update `PATCH`, a
`PREFIX` or `BASE` line holds nothing else.

N-Triples and N-Quads are read formats only. A PUT or POST body sent with
either media type is stored as an opaque non-RDF resource, not parsed as RDF,
and PATCH refuses them with 415. A resource is one default graph, so its
N-Quads lines carry no graph label.
`text/n3` is not produced and falls back to Turtle. When q-values tie, the
stored format wins, then Turtle, JSON-LD, N-Triples, N-Quads in that order,
so `application/*` still yields JSON-LD.

The JSON-LD reader also recognizes the canonical expanded and compacted
profile parameters and echoes the honored profile in `Content-Type`. Its
compacted form is a local, context-free structural compaction: it does not
fetch a remote context and is not the full W3C Compaction Algorithm. See
`skills/jsonld/SKILL.md` for the exact profile behavior.

An unknown `Accept` media type falls back to the Solid default
`text/turtle`. Explicitly refusing every producible type with `q=0` returns
`406 Not Acceptable`. Non-RDF resources preserve their binary media type and
support byte-range reads.

## Discover deployed services and capabilities

Both modes expose a public catalog built with their mounted routes. The Solid router
renders both description formats and their ETags at construction; a rendering failure
prevents startup. Requests reuse the cached representation. Solid serves
`/.well-known/solid` as JSON-LD by default (`Accept: */*` included) or Turtle with
`Accept: text/turtle`; unsupported types, including `application/lws+cid`, get `406`.
JSON-LD keeps the compact `notificationChannel` discovery array and names the
notifications context first, followed by inline extension mappings.
Both representations carry `Vary: Accept` and representation ETags with conditional
GET/HEAD support. The SPARQL service and root GET/HEAD discovery link appear only
with `sparql-endpoint`, independent of the requester's readable resources.

LWS serves its CID description at `/` with `Accept: application/lws+cid`, preserving
its verification key and validators. It includes the protocol conformance URI, one
`PatchSupport` per JSON media type and recursive deletion; `MoveResource`
is absent; changing `up` through a linkset edit or a content replacement with
`Prefer: set-linkset` gets `409 Conflict`.
Notification subscription types come from the catalog (webhook, SSE and WebSocket).
Draft extension terms use the `https://jeswr.org/ns/solid-sd/context/v1` context,
listed after the CID and LWS contexts. Both modes follow the Solid Storage Service
Description draft's shapes.
See [catalog entries and embedding](references/service-description.md) for the
RDF terms, media maps and the `describe::ServiceCatalog` registration API.

## Collaborate with Yjs

The default-off native `crdt-sync` feature mounts ticket and Yjs socket services
in Solid and LWS modes, and registers `CrdtSyncService` in the service catalog.
These routes use the configured browser origin policy.
Solid collaboration room access composes an attached ODRL gate; live compaction,
replay-byte reservations, snapshot cutoffs, bounded awareness clock tombstones,
and socket upgrade Origin checks follow the collaboration contract. Compaction
backs off without progress; reload preserves concurrent appends while peers continue
editing. After an update write reports an error, the relay checks the log
and rereads known files missing from the listing. Each retry refreshes the
timestamp. A bounded history of envelope keys lets a later listing confirm a
replayable write for that revision even when another copy would exceed the flush limit.
Folded resources reported missing by an authorized deletion count as already deleted.
Admission keeps headroom for a compaction snapshot.
The relay refreshes a stale listing once if a member disappears before its read.
Compaction reuses a lone snapshot only if it covers the live document, including deletions.
See [collaboration](references/collaboration.md) for ticket JSON, room templates,
read/write access, awareness, persistent room logs and configurable bounds.
Live updates broadcast before persistence: clients retain their local Yjs state
and append log resources on socket loss before reconnecting and synchronizing.
Room loading and unload compaction are isolated per room. Closed connections release
their presence IDs so a continuously occupied room supports new connections.
Awareness forwarding follows protocol clocks; close cleanup follows the connection
that first announced each state.
Binary messages have limits on protocol record count and aggregate reply bytes.
The native dependency's owned string interface uses the local standard-library adapter
under `vendor/smallstr-shim`; document encoding remains supplied by `yrs`.

## Query readable resources

The default `sparql-endpoint` feature exposes SPARQL Protocol `GET` and `POST`
query operations at `/sparql` in Solid mode and `/.lws/sparql` in LWS mode.
Each request builds a fresh dataset from resources the caller may read under
that mode's access rules. The default graph is empty; the
`http://www.w3.org/ns/solid/sparql#union-default-graph` opt-in selects their union.
Protocol dataset parameters select only from this view. `SELECT` and `ASK`
return SPARQL Results JSON; `CONSTRUCT` returns N-Triples. LWS also accepts
`DESCRIBE` as N-Triples. Solid retains its existing rejection of `DESCRIBE`.
LWS includes readable containers and non-RDF or malformed RDF resources as
empty named graphs, so `GRAPH ?g {}` lists them. Service records and linksets
are absent. LWS Update forms receive `405`. In both modes a query answers from one storage
generation without holding up writes while it evaluates. Under sustained writes, queries switch from
optimistic attempts to a fair assembly barrier. The barrier covers enumeration,
authorization and reads; parsing, dataset construction and evaluation run in
one blocking task after release. Both modes share `SparqlLimits` (`LwsConfig::sparql`,
`LdpState::set_sparql_limits`) and the `SOLID_SERVER_LWS_SPARQL_*` variables. The request
timeout bounds the whole query (`504`), and the working limit what collecting the view holds
in memory (`413`). Setting the working limit also bounds the evaluation and a SELECT response,
and [disables some query plans](references/query.md#limits). At most one query per processor
parses and evaluates at a time. The `barrier_budget` bounds how long a query may hold changes,
waiting and reads together: 500 ms by default in both modes (`503` with `Retry-After`). LWS also
bounds the readable resources (`507`) and the RDF bytes (`413`); Solid has no default for these
two. A listing, authorization check or body that cannot be read fails the query instead of leaving
a graph out; the server logs which resource. Independent LWS mutations retain shared leases.
Recovery publishes restored resource visibility through the same generation gate.

See [query requests, access context and bounds](references/query.md) for examples,
Solid behavior, LWS snapshot semantics, and configuration defaults.

## Run the LWS 1.0 protocol (`SOLID_SERVER_PROTOCOL=lws`)

Set `SOLID_SERVER_PROTOCOL=lws` to serve the W3C Linked Web Storage 1.0 protocol
(tracking `w3c/lws-protocol` main) instead of the Solid/LDP surface. The mode is
self-contained in `src/lws/`: its own authorization server, access grants,
notifications and type index, over the same `Store` backend. It runs over the
`memory` and `embedded` backends only; startup fails with `PSS_SPARQ_BACKEND=http`,
because the remote index does not provide the exclusive ownership the service
requires. HTTP metadata and containment writes carry nonce and epoch guards;
startup establishes the epoch under the lifecycle lease before intent recovery.
The HTTP refusal remains in place independently of those guards.
Anyone authenticated may hold at most 16 access requests and 16 subscriptions (the owner's
subscriptions are counted separately), and each such request body is at most 16 KiB (413).
Both the principal's bound and the storage-wide bound return the same `429`, headers and
problem detail: "this agent may not hold more {what} now". A subscription or access-request create refused by
the store's service pool returns that same answer. Every subscriber has its own capacity in
full; quarantined or held-back subscriptions count only against the owner's total, and
quarantined access requests take no place from live requests or their authors.
Admission bounds are 512 live access requests and 512 non-owner subscriptions, with 512
owner subscriptions counted separately. Held-back and quarantined subscriptions count only
against the owner's share: stored non-owner subscriptions can exceed the 512 total by the
number of those retained records. Quarantined access requests consume no live request place.

**Subscriptions have storage of their own.** In the in-memory store they are admitted against a
service pool (`in_service_pool`, `InMemoryStoreLimits::max_pool_resource_count` and
`max_pool_bytes`, sized for the notification service's bounds), and take nothing from the
content ceilings (`max_resource_count`, `max_total_bytes`).
**Residual:** `MAX_SUBSCRIPTIONS`, `MAX_REQUESTS`, the settlement places, `max_resource_count`
and `max_total_bytes` are storage-wide. Others can fill a shared bound and cause a caller
under its own limit to be refused. Subscription and access-request capacity refusals give
the same answer as the caller's own limit; content ceilings keep the existing storage refusal.
A type-search filter is at most 8 KiB and an
access grant 256 KiB; these limits apply while the body is read. Stored requests or subscriptions
past these bounds at startup (stored
before one was lowered, or written to the store directly) are all loaded and none is removed;
the start logs a line naming the container and what is past which bound, and no new one is
admitted to a bound until it is under it. A subscription create removes up to 16 expired
subscriptions **of its own subscriber's** before it is counted, so the purging it waits for is
its own records'. Everyone else's are removed by an expiry sweeper that runs every 2 seconds
(and when a create goes through) for as long as the server does, whether any create is admitted
or refused. Each sweep looks at most at 256 subscriptions, from where the last one stopped, and
starts at most 16 removals at once, in places of their own that request load cannot take; each
removal is given up after 2 minutes, longer than a healthy store's calls take (a degraded
store may still cut one short; one that never completes holds up no other), and one that fails, is given up or (in a build that
unwinds) panics is tried again after a wait that doubles from 10
seconds to 10 minutes; a removal whose delete the store leaves unknown is settled within that
same deadline, never handed on, so its place comes back with it. The sweeper stops, aborting
the removals under way, as soon as the server's last handle is dropped. Removal is eventual, subject to the store making
progress: removals contend with requests for the store and its index, and a store that never
answers delays them indefinitely. A start removes every expired subscription it loads.
**Expiry is decided by a stored time.** The notification service keeps a wall-clock high-water
mark (seconds since the epoch), and a subscription is expired once its `expires` is at or before
the later of the clock and that mark. Every expiry decision goes through one function that reads
the clock once: before anything outside sees a subscription expire (a read of it answered `404`,
a listing that leaves it out, its removal, a delivery stopped), a time at or past its expiry is
stored as the mark, so a start whose clock was stepped back still finds it expired. The mark is
one small record in the store's index alone (`Store::raise_marker`, under a fragment of the
subscriptions container that no request can name), raised in one step under the index's own
write lock, so a raise that lands late never lowers it; it needs no blob capacity, and its index
entry has a slot of its own, admitted however full the subscription pool is (the slot is kept for
one IRI, the first marker stored; any other IRI of that shape follows the ordinary entry
ceilings for its path). The mark
is only as durable as the backend's own persistence: the in-memory index holds it for the life of
the process; the directory-backed embedded index journals each raise before acknowledging it.
Restoring an independent snapshot taken before a raise restores the earlier mark and loses
expiries decided after that snapshot. The wasm adapter's `PersistentStore` does not claim
`exclusive`, so `LwsState::new` refuses it before reading or writing. It forwards the lifecycle
lease, but holds, restores and atomic markers are neither forwarded nor journaled. A listing,
and the listing a conditional create compares, is read as one snapshot once its lock is held: the
subscriptions it weighs are read, the clock is read once, and the mark is raised before any is
left out. It is written only
when a delivery, a request or the expiry sweeper finds a subscription past its expiry by the clock
and not yet by the mark (at most once for each such second, as concurrent raises wait on one
another); the choice of which subscriptions an event goes to reads only the stored mark and
writes nothing. Notifications start only
over a store whose raise is atomic (the in-memory and embedded indexes); over any other,
`LwsState::new` fails before reading or writing anything. **When a raise fails, the service
halts:** no delivery to any subscription, every request to `/.lws/subscriptions/` answers `503`,
and no subscription is removed, until the expiry sweeper's retry stores the latest time any
decision needed (never an earlier clock). While halted, requests attempt no write of their own:
the sweeper alone retries, waiting longer after each failure (up to ten minutes), and logs at
the first failure and at each doubling of their count (`Notifier::high_water_failures` and
`Notifier::paused` report it). A start that finds no mark, or one that is not a time, while
subscriptions with an expiry are stored expires every one of them (their subscribers may
subscribe again), and stores a mark only once they are all removed (what the start could not
remove, the sweeper removes first); no subscription is created until a mark is stored. **On the
first start after upgrading to a release with this mark, and after a restore that drops
index-only records, every subscription with an expiry is removed this way and its subscriber
must subscribe again.** A mark ahead of the clock (one stored while the clock had jumped
forward) stands, fail-closed: subscriptions expiring before it are expired, and a new
subscription must expire after it. A start logs a warning when it is more than 24 hours ahead.
**To recover**, correct the clock and start once with `SOLID_SERVER_LWS_RESET_SUBSCRIPTION_CLOCK=1`
(then unset it), or, embedding the library, set `LwsConfig::reset_subscription_clock` for one
`LwsState::new`. The recovery runs inside construction, before any subscription is loaded and
before the state (or its store) is handed out, so no request is in flight: it removes every stored
subscription with an expiry (their subscribers resubscribe) and only then stores the clock as
the mark; construction fails, the mark unchanged, while any of them is still stored (start again
once it can be removed). An `LwsState` holds a lease (`store::Lifecycle`) for as long as it
lives. Every `Store` must keep and return one lease through the required
`Store::lifecycle() -> Arc<Lifecycle>` method; wrappers forward their inner store's lease.
`SparqClient::lifecycle() -> Arc<Lifecycle>` is also required: index clients retain the lease,
clones share it, and wrappers forward it. `CompositeStore::new` takes its lease from the index,
so separately built composites over clones of one index share it. `InMemorySparqClient` clones
share both the index and the lease; embedded and HTTP client clones share their leases too.
`CompositeStore` clones share their backend handles, cache, holds and lease. Every clone of
`LwsState::store` and every `Tracked` wrapper shares that lease too, so a second `LwsState`
built over any of them is refused before backend work. Only the holder may lower the mark:
`Store::reset_marker` and raw `SparqClient::reset_marker` check that the guard belongs to their
backend's lease. Custom implementations call `lease.belongs_to(&self.lifecycle())` before
resetting a marker. Only this crate makes a guard. Separately opening a backend creates
a separate in-process lease.
A state that replaces another must be built after the
old one is dropped. Running a second process over the same store directory is unsupported, and
nothing at this release keeps one out. The mark changes only through `Store::raise_marker` and
`Store::reset_marker`: the generic mutators of the store (`write`, `create_in_container`,
`restore`, `hold`, `reinstate`, `delete`, `delete_container_if_empty`,
`delete_with_rules`) refuse an IRI shaped like
the mark (`ServerError::Forbidden`). Marker recognition includes path-based storage roots,
such as `https://pod.example/alice/.lws/subscriptions/#high-water`, using the exact marker suffix
below any HTTP(S) root without a query or fragment. The `.lws/` segment at a storage root is
reserved for services; resource creation cannot name this fragment IRI.
The raw index mutators also refuse every marker operand,
including either containment operand and the parent of an empty-container removal, with a fixed
backend error before backend work. A create whose
purge of its own expired subscriptions halts the service answers `503` and creates nothing. Once
its listing locks are held, a subscription create takes the mark's raise lock and checks again
that the service is not halted and that its expiry is after both the clock and the stored mark
(`503`, `400`), holding that lock through its write and registration, so no raise fails between
the check and the `201`. A create whose outcome the store leaves unknown gives the lock up as it
answers so (`500`), before it is settled. Removal of an expired subscription is plain, retryable cleanup with
nothing written first: a removal that fails, is cut short or whose outcome is unknown leaves it
expired, and it is tried again. Expiry is decided again under the removal's locks, so a
subscriber's `DELETE` of a subscription that expires while it waits answers `404`, as one
already expired does. **Residual (accepted):** the halt and the time it owes are held in the
process alone, and a halt shows no expiry, so a subscription never durably expired (a stop
between the clock passing its expiry and the mark being stored, or a stop while halted after a
failed raise, or a create whose store outcome was unknown, answered `500`, and committed late)
may be delivered to again after a restart whose clock was stepped back before its expiry; nothing
outside saw it expire. A WebSocket receive token's expiry is a latch held in memory: it expires
by the process's monotonic clock, and once expired it never connects again in that process
(a socket it opened is not closed by it); none survives a restart. A
subscriber's conditional subscription create compares its own listing, and holds only that
listing (and the container, shared) while it is evaluated and until the new subscription is
registered (when the store leaves the create's outcome unknown, it normally holds that listing shared
until the outcome is settled, so the subscriber's other creates and removals go on meanwhile):
what it waits on is a change to its own subscriptions, the inline purge of its own expired ones
above, or the owner's conditional create (which holds the container alone, and once queued keeps
later shared holders waiting behind it, so then, for at most the lock wait, another
subscriber's change too), never another subscriber's create or removal otherwise, and never
the sweeper's removal of anyone else's expired subscription, which is listed nowhere (once seen
expired, a subscription stays expired, even if the clock is stepped back; a delivery checks its
subscription again once it has decided the subscriber may read the resource, with nothing waited
on between that check and the send). An access document nested too deeply to store and read back gets 400. A
request's Link headers may declare at most 128 relations holding
64 KiB of targets between them, and `Accept`, `Prefer`, `If-Match` and `If-None-Match` at most
64 members each (431 past either); the targets are weighed as resolved against the resource.
A resource's types, links and linkset are at most 256 KiB together, as stored: a write that would
make them larger gets `409`, and neither its content nor its metadata is written.

```bash
SOLID_SERVER_PROTOCOL=lws \
SOLID_SERVER_LWS_OWNER=https://alice.example/profile#me \
SOLID_SERVER_LWS_AS_KEY_FILE=./as-key.json \
SOLID_SERVER_LWS_NOTIFY_KEY_FILE=./notify-key.json \
cargo run -p sparq-lws-core
```

| Variable | Meaning |
|---|---|
| `SOLID_SERVER_LWS_MOUNT_BASE_PATH` | Native LWS mode only: `1`, `true`, `True`, `TRUE` mount the router at the path in `SOLID_SERVER_BASE_URL`; unset, empty, `0`, `false`, `False`, `FALSE` are off (default, proxy-relative request paths). Whitespace is trimmed; any other value fails startup. See [request mapping](#native-lws-request-mapping). |
| `SOLID_SERVER_LWS_OWNER` | Agent IRI allowed every action on the storage, and the only one who may list or issue grants. |
| `SOLID_SERVER_LWS_OPEN` (or `SOLID_SERVER_OPEN_MODE`) | `1` disables authorization entirely and implies `SOLID_SERVER_LWS_ALLOW_INSECURE_FETCH`. Test-suite use only. |
| `SOLID_SERVER_LWS_SPARQL_MAX_RESOURCES` | Positive integer; default 10000 in LWS mode, no limit in Solid mode. With `sparql-endpoint`, bounds readable resources assembled by one query; exceeding it returns `507`. |
| `SOLID_SERVER_LWS_SPARQL_MAX_BYTES` | Positive integer bytes; default 67108864 (64 MiB) in LWS mode, no limit in Solid mode. With `sparql-endpoint`, bounds authorized RDF bytes passed to parsers per query; exceeding it returns `413`. |
| `SOLID_SERVER_LWS_SPARQL_MAX_WORKING_BYTES` | Positive integer bytes; unset by default. With `sparql-endpoint`, bounds what each stage of one query holds in memory, in both modes; exceeding it returns `413`. While unset, only collecting the view is bounded, at 16 GiB, and an evaluation can use any amount of memory until its first check after the deadline. Setting it, to any value, [disables some query plans](references/query.md#limits). The process needs more than this, so set it well below what the host can spare. |
| `SOLID_SERVER_LWS_SPARQL_BARRIER_MS` | Positive integer milliseconds; default 500 in every mode. Empty means unset. With `sparql-endpoint`, bounds the combined query barrier wait, enumeration, authorization and reads. Expiry releases the barrier and returns `503` with `Retry-After`. Must be less than the mutation admission wait (2000 ms), otherwise startup fails. |
| `SOLID_SERVER_LWS_PAGE_SIZE` | Container and type-search page size (default 100). |
| `SOLID_SERVER_LWS_AS_KEY_FILE`, `SOLID_SERVER_LWS_NOTIFY_KEY_FILE` | P-256 private JWKs for access tokens and webhook signatures. A missing file is created with a fresh key (mode 0600); a generated access-token key's `kid` is its RFC 7638 thumbprint (the webhook key's is `notify-key`). Without a file a key lives only for the process. |
| `SOLID_SERVER_LWS_AS_PREVIOUS_KEY_FILE` | Key rotation: the P-256 JWK (public or private; only the public part is used) the access-token key replaced. It must exist and be a different key from the current one. Keys generated by older builds all carry `kid` `lws-as-1`; when both keys do, the current key goes by its thumbprint instead and the previous key keeps `lws-as-1`, so its tokens still verify. Startup still fails when both files hold the same key, or when the kids collide even after that. It is published in the JWKS, and tokens whose `kid` names it still validate until they expire. To rotate, move the old key file here and point `SOLID_SERVER_LWS_AS_KEY_FILE` at a new path; drop this variable once the token lifetime has passed. |
| `SOLID_SERVER_LWS_TOKEN_TTL_SECS` | Access-token lifetime (default 300). |
| `SOLID_SERVER_LWS_DELIVERY_QUEUE`, `SOLID_SERVER_LWS_DELIVERY_WORKERS`, `SOLID_SERVER_LWS_DELIVERY_PER_INBOX` | Delivery bounds: capacity of each of the independent webhook and stream-publication queues (default 1024; past either bound a notification is dropped and logged), webhook deliveries in flight (default 16), and in flight to one inbox origin (default 2). |
| `SOLID_SERVER_LWS_RESET_SUBSCRIPTION_CLOCK` | `1` runs the notification recovery once at start, before anything is served: every stored subscription with an expiry is removed, then the clock is stored as the notification high water (the start fails, the mark unchanged, while one is left). For a mark stored while the clock had jumped forward; correct the clock first and unset it afterwards. |
| `SOLID_SERVER_LWS_ALLOW_INSECURE_FETCH` | `1` lets the server fetch and deliver to `http:`, loopback and private addresses (CID documents, OIDC issuers, webhook inboxes), and issue HTTP/WS notification capability URLs. Test-suite use only. |
| `SOLID_SERVER_LWS_AUTHN` | Comma-separated authentication suites to offer, of `ssi` (did:key and controlled identifiers), `openid` (OpenID Connect) and `saml` (SAML 2.0). Unset, every suite built in is offered (SAML when `SOLID_SERVER_LWS_SAML_IDPS_FILE` is set). A name that is no suite or that the build does not hold, `saml` without its identity providers, and a suite's own variable set while that suite is left out each stop the start. |
| `SOLID_SERVER_LWS_SAML_IDPS_FILE` | A JSON object of trusted SAML identity provider entity ids to their signing keys (PEM certificate, PEM public key, or public JWK); offers the SAML 2.0 suite. Needs a build with `--features authn-saml`; set without it, or with `SOLID_SERVER_LWS_AUTHN` leaving `saml` out, the server refuses to start. A key that cannot be read also stops the start. |
| `SOLID_SERVER_LWS_TRUSTED_OIDC_ISSUERS` | Comma-separated OpenID Provider issuers (exactly as their ID Tokens' `iss`, which must equal the discovery document's `issuer`) whose identities get the reserved half of the DPoP replay cache. Every other provider shares the other half, each provider and each identity held to its own share, so open registration elsewhere cannot lock out these providers' users. Needs the `authn-openid` feature (on by default); set without it, or with `SOLID_SERVER_LWS_AUTHN` leaving `openid` out, the server refuses to start. |

What the server exposes, all discoverable from the storage description
(`GET /` with `Accept: application/lws+cid`):

- **Storage**: `application/lws+json` containers with paging links, data resources with
  conditional requests and single byte ranges, `POST` with `Slug`, `PUT`, `PATCH` of a JSON
  data resource with RFC 6902 JSON Patch (`application/json-patch+json`), `DELETE` (with
  `Depth: infinity` for non-empty containers), and RFC 9264 linksets at `{resource}.meta`
  (a linkset has none of its own: `{resource}.meta.meta` is `404`, or the challenge),
  which take `PATCH` with JSON Patch and `PUT` of a whole `application/linkset+json` document
  (both advertised in `Allow`, the patch format in `Accept-Patch`; a failed precondition gets
  `412`, another content type on a `PUT` `415`). A linkset `PUT` replaces every user-managed link
  in one write and is checked as a `PATCH` result is (its `204` carries no `ETag`, since what is
  stored is the document resolved and with the server-managed links; a `GET` reads the tag); its body is at most what the metadata may
  hold (`413` past it, unread), and before it is parsed a scan that keeps nothing charges it as
  the patch is charged and refuses it (`413`) past what keeps parsing it (the same reader again,
  keeping what it reads) within the linkset cost budget beyond the body itself; a number in it
  gets `422`, text that is not JSON (or nests past what the parser reads) `400`, a partial `PUT` (`Content-Range`) `400`. A linkset `PATCH` or `PUT` changes only user-managed links: the
  server-managed `type`, `self` and `linkset` relations of the resource keep the server's
  values. A result naming an `up` for the resource's own context other than its exact
  parent container gets `409 Conflict`, after authorization and preconditions and before
  any write. This applies to linkset `PATCH` and `PUT`, and to `Link` headers on content
  replacement with `Prefer: set-linkset`; the same parent is accepted. Plain content `PUT`
  ignores `Link: rel=up`. The storage offers no `MoveResource` capability.
  A result that is not a linkset document gets `422`. Its relative `anchor` and
  `href` values are resolved against the linkset's own URI (RFC 9264 section 4) and stored
  absolute; one that is not a URI reference gets `422`, as does a target attribute not shaped as
  RFC 9264 section 4.2.4 says (`title`, `type`, `media` strings; `hreflang` and extension
  attributes arrays of strings; `name*` arrays of `{value, language}`). A linkset `PATCH` body
  is at most 8,192 bytes (`413` past it, before it is parsed): reading a JSON Patch holds at
  most a measured, doubled 256 bytes per byte of text whatever its shape, so the parsed patch
  stays within 2 MiB. The patch is applied with every value charged what it allocates (64 bytes
  each, plus 704 per object and 160 per member, since an object allocates a whole map node),
  within 2 MiB, checked before each value is copied. Before anything is resolved the result is
  held to 256 entries, 1024 targets and 4096 bytes per anchor, relation and `href` (resolved
  ones included), and its worst-case cost (every value it holds, its size twice, and each
  relative reference grown by the base) to 2 MiB; past any of these, `413`. A document with
  members besides `linkset` gets `422`. A `Link` header on a create or replace is held to the
  same target and length caps (`431` past them). Every write that stores a linkset (a create, a
  replace, a linkset `PATCH` or `PUT`) checks the document it would serve, with the server-managed links
  put back and the representation's size at its longest, against exactly what a linkset `PATCH`
  checks its target with (those caps, that cost, and the metadata's size limit), and gets `413`
  past it, so whatever is stored can be patched. A linkset stored before these checks that
  passes them takes only `remove` and `test` operations (others get `413`) until it is within
  them again. Metadata that nests too deeply to store gets
  `422`. The links the type index matches are the stored linkset's own. A
  `Link` header's `rel="anchor"` is never taken as a link (`anchor` names an entry's context).
  Errors are `application/problem+json`. Bodies are stored as sent, so a body with a
  `Content-Encoding` other than `identity` gets `415`. A precondition header sent as several
  lines counts every line; an entity-tag list that cannot be read by the RFC 9110 grammar gets
  `412` (a comma inside a quoted tag is part of the tag; an empty list names no tag), and a date that is not one valid
  HTTP-date is ignored. A `POST` whose name is taken (or is being created,
  written or deleted right now) gets a numbered name and then a random suffix; when every try is
  taken it gets `409`. A JSON Patch is applied whole or not at all: one that is not a valid
  patch document (an operation naming a member twice included) gets `400`, one that cannot be
  applied (a missing path, a failed `test`) gets `422`, another patch format or a resource not
  stored as JSON (`application/json` or a `+json` type, which it keeps) gets `415` with
  `Accept-Patch`, checked before the preconditions, and a result larger than the body limit, more
  than 1,000 operations, or work past four times the body limit gets `413`. Numbers are never
  read as binary floats: each is kept as its text, so one a patch does not touch is written back
  as it was (members are written in name order), and `test` compares numbers as the decimal
  values their texts denote (zero is zero whatever its sign or exponent). A number longer than
  1,024 characters, or whose power of ten does not fit 64 bits, in the patch or the resource, gets
  `422`; a resource whose text is not JSON as written gets `415`. Sizes are those of the JSON as
  written, and a `test` is charged for what it reads of both sides. A patch reads what it patches (whether
  even an `add` of one member applies depends on the document's shape, format and size), so a
  `PATCH`, of a resource or of its linkset, needs Read as well as Modify, and without it is
  refused (`401`/`403`) before anything about the target answers it. A `POST` whose request is cancelled after the member is written is
  still announced; a `DELETE` that fails, and is being put back, announces nothing. `livez` and
  `readyz` are never
  given to a member of the root container, because the probes answer those paths. Stored metadata that cannot be read
  makes a request fail with `500` rather than fall back to defaults.
- The authorization server serves metadata at `/.well-known/lws-configuration`, keys at
  `/.well-known/lws/jwks`, and RFC 8693 token exchange at `/.well-known/lws/token`
  for an origin-only base. For bases with a path, see
  [native LWS request mapping](#native-lws-request-mapping).
  A Solid-OIDC ID Token is one carrying `webid` or addressed to `solid`. It must carry a
  `webid` that is an http(s) URL (that WebID is the agent), have an `aud` array holding
  both `solid` and its `azp`, be
  bound by `cnf.jkt`, and come with a `DPoP` proof of the bound key on the token request
  (RFC 9449: `htm` POST, `htu` the token endpoint, fresh `iat`, unused `jti`). Any other ID
  Token's agent is its `sub`, whose controlled identifier document names its OpenID
  Provider; it must be addressed to this server, and when bound by `cnf.jkt` it needs the
  same proof. The proof key is matched by the thumbprint of the key itself, whatever its JWK
  spelling. The identity document may be Turtle (asked for first) or compact JSON about the
  subject whose only contexts are the CID, DID or LWS ones, read by its keys (the Solid issuer
  by its full IRI, as a node reference `{"id": …}`). Any other JSON-LD form (expanded,
  flattened, a graph, an inline or nested context) is not expanded and names no issuer. A token time
  (`exp`, `iat`, `nbf`) may carry a fraction (RFC 7519 NumericDate); one that is not a number
  between 1970 and 9999 is refused.
  A SAML 2.0 assertion (`urn:ietf:params:oauth:token-type:saml2`, base64url) is taken from the
  identity providers in `SOLID_SERVER_LWS_SAML_IDPS_FILE`: it needs an enveloped XML-DSig
  signature over the whole assertion (exclusive canonicalization, SHA-2, RSA or ECDSA
  SHA-256) under the issuer's key, a validity period around now, an audience restriction
  naming this server, an http(s) URL `NameID` (the agent) and at least one satisfied bearer
  confirmation, whose `Recipient` is the client. Subject confirmations are alternatives (SAML
  core 2.4.1): unsatisfied ones (expired, holder-of-key, ...) are ignored, the satisfied ones
  must name one client, and the assertion holds until the latest of them ends.
  The token endpoint checks the subject token's expiry once more just before it issues, so
  a token that expires while a suite fetches documents is refused.
  Each authentication suite lives in its own package (`sparq-lws-authn-*`, each an `authn-*`
  feature of `sparq-lws-core`) and implements `sparq_lws_authn::Suite`: did:key and controlled
  identifiers are `sparq-lws-authn-ssi` (`authn-ssi`, on by default), OpenID Connect is
  `sparq-lws-authn-openid` (`authn-openid`, on by default), SAML is `sparq-lws-authn-saml`
  (`authn-saml`). `LwsConfig::register_suite` offers one (never for a token type an offered
  suite takes), `LwsConfig::suites` lists them, and the metadata lists their token and
  identifier types. `SOLID_SERVER_LWS_AUTHN` picks among the suites built in.
  Rust suites using `sparq_lws_authn::jose` exchange `p256::PublicKey` from `p256` 0.14.
  The SAML `TrustKey::P256` and SSI `MultikeyPublic::P256` variants carry the
  same type. With a `p256::ecdsa::SigningKey`, use `jose::sign_es256(&key, message)`
  for the same deterministic signature as `EcKey::sign`. Call `to_bytes()` on the
  result for raw JWS bytes. The server's signing key files still use P-256 JWKs.
  Storage requests take `Authorization: Bearer <access token>`; a missing or bad token
  gets `401` with `WWW-Authenticate: Bearer resource_metadata="…", realm="…", as_uri="…"`.
  For paths without dot segments, each challenge names RFC 9728 metadata for the exact
  requested resource URI, with its query removed: insert
  `/.well-known/oauth-protected-resource` before its path.
  Preserve percent-encoding and trailing slashes: `/c` and `/c/` have distinct metadata
  URLs. The origin root uses `/.well-known/oauth-protected-resource` without a suffix.
  Paths with literal or percent-encoded `.` or `..` segments keep the storage-root metadata
  URL in challenges. GET and HEAD serve metadata for paths within the storage and service
  endpoints, including `/.lws/subscriptions/`; paths outside these scopes or containing
  dot segments return `404`.
  They return JSON with an ETag and `Cache-Control: public, max-age=300`;
  `If-None-Match` revalidates it. The document has `resource` equal to the exact resource
  URI and `jlws_storage_description` equal to `<base>/`,
  `authorization_servers: ["<base>"]` (exactly the AS metadata issuer, without a
  trailing slash), and `bearer_methods_supported: ["header"]`. It omits `resource_name`
  and DPoP algorithm metadata: storage access uses bearer tokens; a DPoP proof on the
  subject-token exchange is a separate operation. AS metadata is also available at
  `/.well-known/oauth-authorization-server` for an origin-only base. Both AS aliases
  and the protected resource metadata support CORS fetches without credentials.
  The storage-description pointer serves the existing CID with `Accept: application/lws+cid`.
  Every LWS challenge keeps the `Link` with `rel="https://www.w3.org/ns/lws#storage"`.
  The first auth parameter is `resource_metadata`; `realm` equals the storage root and
  access-token audience, and `as_uri` is retained for transitioning clients. An anonymous
  challenge has no `error`; a rejected bearer token adds `error="invalid_token"`.
  For per-resource metadata, validate that `resource` equals the requested resource URI
  character for character.
  Metadata depends only on the request path and fixed server configuration; its body and
  ETag are identical for every caller regardless of whether the resource exists.
- **Access grants and requests** (Access Profile) under `/.lws/grants/` and
  `/.lws/requests/`. Documents need an `@context` that includes
  `https://www.w3.org/ns/lws/v1` (otherwise `400`). Grants are ODRL-style policies with
  client, format, type, purpose and dateTime constraints. A target's `type` is
  `DataResource`, `Container` or `StorageResource`, and its values name single resources,
  not their members. A policy with no `target` covers every resource of the grant's
  `storage`. A `purpose` constraint never holds, because the draft does not say how a
  request states its purpose. A `format` constraint compares media types as RFC 9110 does
  (case-insensitive type, subtype and parameter names, quoted or bare values, any parameter
  order). The owner and a resource's creator are always allowed. Grants and access requests
  are created and removed in one store step each, and memory follows the store: what the
  container lists is what a start puts in force. A create takes the container (waiting at most
  two seconds, then `503` with `Retry-After`) and the record's own lock, refuses a name already
  stored, and writes the record. A write that reports a failure is checked against the listing:
  listed, the create answers `201` and the record is in force; not listed, `500`; not known
  (the listing cannot be read), `500` "not known" with the request open to retry, and the
  record is put in force once the listing shows it. A write whose outcome can still change
  (over the `http` backend, an update that timed out or failed in transit, which `sparq-server`
  may still apply) is fenced first: the client writes a fence that the update, if it has not
  been applied yet, finds and then does nothing. Only a listing read after the fence counts
  as "not listed"; until the fence lands, the create answers `500` "not known" and keeps the
  record's lock and quota place, and the record is put in force if it landed. Until it is
  settled, the record's narrowest listing normally stays held, shared: a subscriber's own listing for
  a subscription, the container's for a grant, a request or an owner's subscription. So a
  conditional create evaluated on that listing waits for the outcome (`503` past the lock
  wait), and two with one entity tag cannot both register. A conditional create whose
  precondition compares no state (a bare `*`, the only form anyone but the owner may send to
  the grant and request containers, or a date, which a service listing does not carry) asks only whether the container exists, and
  takes its listings shared as an unconditional create does, so it neither waits on a removal
  being settled nor holds up other creates. A fence is
  one triple, kept for good in the index's reserved `urn:pss:index#fences` graph (the update it
  fences may still arrive at any time): the graph grows by one triple per write that failed this
  way. At most 256 record changes are in progress or being settled at once. In closed mode,
  at most 16 unknown outcomes are being settled for one principal, identified by its subject
  (anonymous requests share one principal). Ordinary writes and lock waits consume only a
  shared place; the principal place starts at an unknown answer and lasts until its outcome is
  known. Memory confirmation retains only the shared place.
  Open mode skips the principal ceiling. Already-running changes first try a principal permit
  without waiting. If none is free, they release the high-water gate and every listing lock
  before waiting, retaining only their shared change place, record lock and request admission.
  A pending-listing claim preserves conditional tag checks through memory confirmation.
  A subscription claims only its subscriber's listing, so the owner's whole-listing conditional
  creates continue; a record listed only in its container claims that container. Comparisons
  on a claimed listing answer `503`; unconditional creates continue. Released subscriber and
  container-only listing guards are not reacquired. Only a subscriber record's container is
  held shared while its arrival or removal is confirmed, preserving the owner's whole-listing
  conditional-create window. That guard is taken before the SPARQL publication lease.
  New changes by a principal already at its unsettled ceiling are refused.
  Client changes use the requesting subject, including deletion of a quarantined record;
  automatic cancellation after a failed delivery or stream withdrawal uses the subscriber's
  subject. Closing a stream precedes its durable removal, so settlement does not extend
  revocation; live stream cancellation uses the shared change places, preserving the expiry
  sweeper's separate maintenance places.
  Both bounds answer the same `503` with `Retry-After`. Dropping a place releases every
  permit it holds. The expiry sweeper keeps its separate maintenance places.
  Once an outcome is known, its principal permit is released before memory confirmation.
  The claim remains until that confirmation finishes. Its shared place follows
  the resulting notification through selection and webhook queueing; maintenance announcements
  retain their maintenance place through that work. Those places are released before waiting
  on any stream publication gate. Principal bookkeeping ends with the last change.
  Residual: the shared places can be filled by multiple principals, so a caller under its own
  bound can still receive that same refusal. The tasks that settle them belong to the
  server's state and end when it is dropped, leaving the record as the store has it for the next
  start to load. A record is announced (`Create`) as it is
  put in force, so one confirmed only after its create answered is announced then. A revocation (or a request's withdrawal)
  takes the record's lock and the container's the same way (at most two seconds, then `503`),
  and takes the grant out of force while the removal runs: `204` once confirmed revoked;
  `500` "still stored" when confirmed still listed (the grant back in force). A settled
  Storage failure whose existence and listing reads both fail answers `500` "not known
  yet" and keeps the grant out of force until background settlement reads the listing.
  An insufficient-storage refusal keeps its refusal handling. A removal whose outcome can still change
  is fenced the same way: until its fence lands, the answer is `500` "not known yet", the grant
  stays out of force, and it is removed or put back once the listing read after the fence
  says which. A request waits for its fence at most as long as for a lock (two seconds, shared
  between the fences it writes), then answers so and leaves the fence to the background; the
  container stays held until that background settling is done. In the background each attempt
  at the fence is given longer, from two seconds doubling up to the store's own call timeout
  (`Store::call_timeout`: 30 seconds by default, `STORE_CALL_TIMEOUT`; an `http` index built with
  `HttpSparqClient::with_timeout` uses that timeout), clamped between two seconds and
  one hour per attempt, so a fence slower than one hour is retried rather than waited
  on indefinitely. A removal whose fence lands with the record still stored is answered at once from the listing.
  Putting a change back while a request waits on it (its own rollback or commit, with its locks
  held) tries each step up to three times with short growing waits between, each attempt
  waiting for a fence two seconds at most (counted from the store's answer to the write it
  fences). A `Fence` step whose deadline expires is left at once; quick errors get the normal
  retries; a step whose write failed unsettled and whose fence has not succeeded is never tried
  again in the request: it is set aside with the rest, its fence first, and the set-aside (which
  holds the locks) fences it before putting the step back, so a write that arrives late can no
  longer undo what was put back since. The background put-back of a set-aside change, and the
  settling of intents at start-up, differ in their waits: start-up waits as the store's call
  allows; every background fence call uses a capped per-attempt budget, including the first call.
  After a container touch lands, owed intents are cleared under a shared two-second fence
  budget. At the deadline the request returns while a detached task holding only the store
  finishes any in-flight delete and clears remaining records with capped fence attempts,
  without retaining the state or its lifecycle lease or owing another touch. A touch with no
  owed intents starts no clearing task.
  Both fence a step's unsettled write before
  trying the step again. Forward writes, metadata deletes, member removals (including
  legacy edges), and intent writes retain their fences in the journal: rollback fences
  before restoration, recreation or Forget, and commit fences before changing the intent.
  A removal whose fence lands but whose outcome cannot then be read stays out of force and is settled in the background once the
  listing can be read. A removal the store refuses for
  want of room answers `507`, the record still stored and back in force. A subscription
  being cancelled hears of no change from the moment its removal begins until it is back in
  force. A record holds its place in the request
  quota until the store confirms it is gone: while its create's outcome is not known and while
  its withdrawal runs. Nothing a start puts back in the background begins until every step of
  the start that can fail has succeeded. A stored grant or request that cannot be read stops
  the start (a later start reads it again); one listed but gone is skipped; one whose stored
  body is not a record is quarantined at every start until the owner deletes it: it grants
  nothing, is listed without taking a place from access requests, and answers `500` to a read.
  A new request notifies the owner's inbox when the owner's JSON(-LD) identity document
  names one. A new grant notifies the inboxes of the requests its assignees made themselves,
  as well as its own `inbox`.
- **SSE and WebSocket notifications** share `/.lws/subscriptions/` with webhooks.
  POST `SseSubscription` or `WebSocketSubscription` with `topic` and optional `expires`.
  Creation alone discloses the capability URL: SSE `source` and `receiveFrom`, or
  WebSocket `receiveFrom`. GET inspects the subscription without redisclosing it;
  DELETE cancels it. Delivery and replay recheck the subscriber's resource access.
  A confirmed denial returns `403` on connect or closes an open WebSocket with `4403`
  (SSE sends `event: revoked`), withdrawing the subscription: subscribe again.
  An undecided access check returns `503` with `Retry-After` on connect, or closes
  an open WebSocket with `1013` (SSE ends without `revoked`). Keep the capability
  and reconnect when access checks recover. A halted notification service also
  closes for retry and keeps the subscription, including when it halts during a
  pending topic check. Any confirmed readable topic wins, even while another waits;
  otherwise a transient undecided topic keeps the whole check undecided, even if
  another topic is denied. A hidden or changing topic uses its prior access state:
  a confirmed denial still denies, while a readable hidden topic, a store read
  failure or a check timeout is undecided. Stored metadata that does not parse
  denies (`ServerError::InvalidMetadata` from the Rust metadata API, still HTTP
  `500` for resource requests). An unreadable absent topic is denied like a stored one.
  A slow WebSocket consumer also closes with `1013` but withdraws the subscription;
  inspect its record before reconnecting. Capability lookup probes a SHA-256 digest
  index and does not scan other principals' subscriptions; the token itself is never
  retained. A second stored record with the same digest is quarantined and counted
  in the service quotas until the owner deletes it.
  SSE retention is bounded by event count, age and serialized body bytes, with
  Last-Event-ID replay or reset for evicted cursors. Replay drains before live frames
  without holding the registration gate; webhooks enter their delivery queue independently
  of stream publication. See the [stream bindings reference](references/notification-streams.md)
  for connection limits, expiry defaults, control events, record compatibility and examples.
- **Webhook notifications** under `/.lws/subscriptions/`, signed per RFC 9421 with the
  key in the storage description's `verificationMethod`. The signature covers `@method`,
  `@scheme`, `@authority`, `@path`, `@query` (so a notification for an inbox with a query is not
  valid for another query), `content-type` and `content-digest`. Deliveries go through a bounded queue and worker pool (see the
  `SOLID_SERVER_LWS_DELIVERY_*` variables); a Delete is announced only once the removal happened.
  Each delivery attempt, retries included, first checks that its subscription still exists and
  has not expired, and that the subscriber may still read the resource, reading the resource under
  its shared lock, as a GET does. A Delete is checked against
  the resource as it was before removal; when that could not be read, only the owner (and
  everyone in open mode) hears of the Delete. A delivery that fails a check is dropped. A subscription
  to a resource's linkset (`{resource}.meta`) hears of each change to the resource as of the
  linkset, and is authorized as the resource when it is created. A delivery never waits on a
  resource that is set aside, even one set aside while it waits, and checks its subscription
  again once it holds the lock. An Update is announced by the task that runs the write, so a
  client that goes away mid-write does not keep subscribers from hearing of it. Who hears of a
  change depends on the subscriptions and grants in force at commit and the resource's
  metadata and format then. The writer captures the event, registration sequence, shared policy
  array and resource snapshot while holding its locks, without selection work. If an owner
  content-only PATCH omitted its early snapshot, commit may read metadata after its final
  live/pending-reader check.
  Selection and authorization run on a spawned task that the response never awaits. Creating or removing an access grant, an access request or a subscription is announced to
  subscriptions to its own service container (not to one to the storage root): the owner and the
  record's author may hear of it. A stored subscription that cannot be read stops the start; one
  whose stored body is not a subscription is quarantined as access records are: listed to the
  owner, counted only against the owner's total, `500` to a read, removed by the owner's `DELETE` as any
  record is. A subscription is created and cancelled as an access record is, by the same code.
  Each topic of a new subscription is checked before its lock is taken: one the subscriber may
  not read is refused (`403`, or `401` anonymous) at once, whatever its state. Access is decided
  before the store is asked whether the topic exists, so that refusal, and the work done before
  it, are the same whether it does. One it may read
  is checked again under its lock, waited for at most two seconds (then `503`), or answered `503`
  at once while set aside. The bound on deliveries prepared for one change counts only authorized
  ones: a subscriber that may not read the resource takes no place from one that may. Once it is
  reached the subscriptions left are neither authorized nor notified, and are logged and counted
  apart (`Notifier::unprepared`) from dropped deliveries (`Notifier::dropped`), each of which was
  owed. Both are counted in memory from the start, and only for a change that happened (a delete
  that fails counts nothing). The authorization for one change has no budget of its own (one
  party's subscriptions that may not read the resource could spend it before an authorized one is
  reached): selection checks each subscription in force at most once. The admission totals
  normally cap these at 1,024; already-stored records past a bound remain loaded as described above.
  Each decision uses the commit snapshot and grant policies shared by that change.
  `Snapshot::from_parts(meta, format)` constructs that snapshot from state the change already
  holds, and `AccessStore::grant_policies()` returns a shared `Arc<[Policy]>`, rebuilt when a
  grant changes. Subscriptions registered after capture are excluded. The withdrawn set is
  also captured through an Arc snapshot: a subscription withdrawn at capture stays excluded
  even if restored before selection; one withdrawn later remains eligible for initial selection.
  Selection excludes subscriptions expired by the high water, and delivery still checks current
  withdrawal and access. Selection, authorization, accounting, queue
  admission and delivery run on the notification task (`Notifier::send`). A recursive delete
  passes its committed changes to one task with one shared delivery bound. The response never
  awaits that task. The task retains the request's admission slot through selection and webhook
  queueing, then releases it before stream publication waits. Selection remains within the
  concurrency ceiling after the response. Scheduling may still run it before
  the response reaches the client.
  Pending stream publications take separate storage-wide delivery places before request
  admission is released, retaining them through publication and its access checks. Their queue
  has the same configured capacity as the independent webhook queue; overflow is dropped and
  logged without waiting or changing the successful write response.
  Pending notifications retain their order within one batch. Separate commits use independent
  tasks and have no cross-commit delivery-order guarantee; stream cursors follow publication
  order. Trash moves (through DELETE or POST) and trash restores use the same commit capture,
  background selection and admission handoff. A move retains the resource's pre-delete state;
  a restore captures each restored resource's creator and format. The internal CRDT room-create feed
  also runs on that task, including when the subscription notification service is halted.
  Content-only PATCH reuses the metadata read by its locked Read authorization check;
  open mode needs no LWS metadata lookup because every subscriber may read. Closed-mode owner
  PATCH reads a snapshot only when the notifier holds a non-owner subscription or a pending
  non-owner registration, checked through constant-time counts. If the early read was omitted,
  commit captures registration eligibility first, then checks those counts again under the
  resource locks and reads metadata if needed. This includes subscriptions to parent and
  ancestor containers registered during the write. Pending registrations keep their count
  through an unknown store outcome until confirmed or absent. With no non-owner subscriptions
  or pending registrations, owner PATCH reads no LWS metadata. Creator-only authorization
  still parses only the creator for ordinary checks; PATCH retains full metadata from those
  same bytes for notification capture, without another store lookup. Malformed unrelated
  fields do not change the ordinary creator decision, but leave capture unreadable.
  In-memory blob/index ceilings emit `BlobError::ServicePoolFull` or `SparqError::ServicePoolFull`;
  record creates preserve them as `ServerError::ServicePoolFull`. That typed signal maps to a
  quota `429` for subscriptions and access requests; general `InsufficientStorage` refusals retain `507`.
  Encrypted service-pool creates preserve that signal too; writes, restores, reads and
  wrapped-key bookkeeping map capacity refusals to `507`.
  A recursive delete too large to put back is refused before any of its
  notifications is prepared.
- Writes and deletes are **whole or not at all**: a PUT that changes metadata, a linkset PATCH or PUT and a permanent `DELETE`
  (a whole `Depth: infinity` subtree included) record what each store step replaced and put it
  all back when a later step fails, so content, metadata, listings and validators (`ETag`,
  `Last-Modified`) are as they were. A recursive delete too large to put back is refused with
  `409` before anything is removed. Nothing is copied to put a resource back: the store holds
  the bytes its record points at (a hold, itself stored, so a stop leaves nothing unaccounted
  for) and the record is put back pointing at them, validators included. Each change's holds are
  its own (two changes holding the same bytes each release only theirs). Bytes a record leaves are
  reclaimed in two steps through the index, whichever server instance acts: they are first named
  as being reclaimed, in one step that also finds no record naming them (a resource's, or a
  hold's), so none can come to name them again; only then are they deleted (a reclaim a stop cut
  short is finished at the next start). That step relies on the index applying updates one at a
  time: the embedded store or sparq-server; another SPARQL endpoint is not supported behind a
  storage that holds bytes. The holds go once the change is kept or put back, and a start
  releases any of this storage's holds whose change's intent is gone or says it was kept. So no delete is
  refused for the size of what is stored, and none answers `507` for want of room to copy it.
  Residuals: what bounds a recursive delete (`409`) is how many resources it removes and the size
  of their metadata (types, links and linkset, which it reads to decide who may act on them while
  the delete is in flight), never their content; hold records (a few fixed fields per resource a
  change touches) are not counted against the storage's quota, but intents are (each carries the
  metadata records it would put back), so in a storage at its ceiling a change that needs one is
  refused with `507`; a store that fails may fail the change (`5xx`, below) whatever was asked;
  and a hold whose release fails keeps its bytes until the maintenance sweeper releases it again
  (or, the process stopping first, the sweeper's bounded wait list being full, which is counted
  and reported, or the hold being one whose taking failed part way, the next start); a start fails, rather than leave a hold to nobody, when the
  holds cannot be listed, a holder's intent cannot be looked up, or a release that fails cannot
  wait for the sweeper (each asked a few times first); and a response's status, timing and quota
  outcome are independent of the content of the resources a change touches, not of their
  metadata, of the room others leave in the shared quota, or of the backends' and the index's
  own work. A start
  settles every intent of its storage and releases holds as if no other process served it: one
  storage is served by one process at a time. The LWS service starts only over a store whose
  index is this process's alone (`Store::exclusive`): the in-memory index, or the embedded one,
  whose directory is locked to its graph from open to drop (sparq-core's directory lock, held
  by the graph on its actor's thread). If that thread panics the graph, and with it the lock,
  is dropped, and every later store call fails (`5xx`): the index is never used without the
  lock. Over any other index (a remote SPARQL endpoint, or a store that does not say; the wasm
  host's persistent store does not say) the start fails before anything is read or written.
  The lock is `<dir>.lock` beside the index directory, when it exists or can be created, and
  `sparq.lock` inside it; an index directory whose parent is not writable is held by the inside
  lock alone and serves; compaction that must swap the index's root directory is refused.
  A graph a failed compaction froze is reported
  as a failed store call (`5xx`), never served: restart to re-open the directory. When putting back fails too, it is tried a few more times with the
  resource's locks held; if it still fails the request ends with `5xx` and the resources
  (with the containers whose listings they change) are **set aside**: answered `503` (`Retry-After`) at once, to a caller that may act on them, while a background task, holding their
  locks and no request's admission slot, keeps putting the change back, so no other request sees
  the half-done state in between; a recursive delete sets aside everything under it it had not
  reached too. A request already waiting on a lock when its resource is set aside is answered
  `503` then, not left waiting. A resource stays set aside until every stuck change to it is
  put back. While set-aside changes hold 256 MiB or more to put back, new writes are answered
  `503` too (reads go on). Every route but the type index and search authorizes a request
  before it says anything of this:
  a caller that may not act on the resource (or record) gets the same `401`/`403`/`404` it gets
  when nothing is set aside. Whether it may is decided on what the resource was before the stuck
  change began (whether it was there, its metadata and its format, as the change's journal
  staged them before its first step), never on what the change wrote meanwhile: access the
  change would newly grant is not met, and access it would remove still is. When that cannot
  be read, only the owner hears of the state. A new subscription is told its container is set
  aside only once every topic is authorized. The same holds from a journaled change's first step
  until it is done or set aside (while it is part way, or being put back under its locks): a
  request, or a subscription's topic, that comes without the lock is decided on what the resource
  was before the change began, so a caller only the change's own new metadata would authorize is
  refused at once, and only one the earlier state authorizes waits on the lock (the check that
  counts is made again under it). A check without the lock is made again whenever a change to its
  resource began or ended while it read (a reply can come back after the change is over), and
  refuses if that keeps happening. A write's container is touched by the task that runs its store
  calls, so a client that goes away mid-write cannot leave the container's date behind. A
  create whose store reply was lost is removed whole the same way. A write that changes
  metadata and a permanent recursive delete first store a durable intent: what each resource it will
  change holds now, kept as a member of a `urn:` container outside the storage (no request can
  name it). The intent is cleared once the change is put back, or once it is kept and its
  container's date has been moved on (until then it names that container); one a process stop
  left is settled when the server next starts, before it serves anything: a change cut short is
  put back, and only then (once nothing is left set aside) is a kept change's container
  touched, so no change put back can restore a container date from before it; a touch that
  waited is made, retried until it lands, once the set-aside changes are settled (every one is
  hidden before any is put back). Every intent is
  read before any is settled, so one that cannot be read stops the start with nothing changed
  or left running; what cannot be put back then is set aside as above. When a kept change's
  intent cannot be recorded as kept, it is read back (the store may have done it, the reply
  lost): still holding its plan, the change is put back and the request fails; otherwise the
  change is kept. While it cannot be read, the request fails and the change is set aside, to be
  settled the same way from its intent, and its container touched after. A
  create needs none: its metadata is written before its content and removed after it, so no
  stop leaves content without its metadata. A container listing never shows a change in
  flight to a member: quiet listings share the container lock and only try member locks.
  When a listing encounters a busy member or detects an overlapping change, the server
  discards that attempt and redoes the listing once under the exclusive container lock.
  The fallback skips member locks. Member changes hold the container through commit or
  put-back. If acquiring the exclusive lock exceeds the usual lock wait, the server returns
  `503` with `Retry-After`. A resource set aside for recovery still answers `503`.
  A container whose modification time has not yet been, or could not be, moved on after a
  change has no `Last-Modified` until it is, so `If-Modified-Since` never answers `304`
  on a stale date. A listing's `Last-Modified` is the latest of the container's own time and
  every member's, so a change whose touch a stop lost still moves it on; a member whose time the
  backend does not record is listed without `modified`, and the listing then has no
  `Last-Modified`; so has one whose container's own time is not recorded. An unknown time is never
  stated as the epoch: a linkset's `self` entry then omits `modified`. Every change to the store (a request's own steps, a touch, a rollback or a
  retried undo) goes through one tracked path, and a listing made while a change to the
  container or a member is in flight has no `Last-Modified`. A PUT with `Content-Range`
  (a partial PUT) is refused with `400`.
- A `Link` target that is not a URI reference is refused with `400`; entity tags in
  `If-Match`/`If-None-Match` compare byte for byte, obs-text included, and an empty list matches
  nothing. A write whose precondition compares the target's state (a tag in `If-Match` or
  `If-None-Match`, or an `If-Unmodified-Since` the write evaluates) needs Read on the target too,
  and on a conditional `POST` Read on the container whose listing it compares (an access request's
  listing is the owner's alone): a writer without it is refused (`401`/`403`) whatever the
  outcome would have been. On LWS resource `DELETE`, `If-None-Match: *` requires Read.
  A non-reader's data `DELETE` with `If-Match: *` is treated as unconditional, answering `204`
  for settled present and absent targets with the same full-budget and set-aside-parent checks,
  so for a caller without Read that `204` does not confirm the target existed.
  Other `If-Match` values on `DELETE`, including malformed or empty lists, require Read too.
  `POST` with `If-Match: *` or `If-None-Match: *` works without Read, since even an
  unconditional create discloses whether its container exists. Tags and applicable dates
  still require Read on every method. The Read check comes before authorization waits,
  existence, metadata and format lookups. A bare `*` can avoid generating a listing.
  Service containers (grants, requests and subscriptions) retain their existence-only `*`
  handling. When `Accept` selects the description, a conditional `POST` to the storage
  root compares its public storage description, which needs no Read. A data `PUT`'s, or any
  `PATCH`'s, `204` carries the new `ETag` (of the resource, or of its linkset) only to a writer
  that may read the result; a linkset `PUT`'s `204` carries none. A write whose outcome would
  follow from what is stored needs Read as well as Modify (or Delete): a `PUT` replacing a data
  resource (it keeps the stored links and types, which decide whether it is admitted), a whole
  linkset `PUT`, every `PATCH`, and a container `DELETE`. A `Slug`
  names a new member only for a writer that may read the container; anyone else's member gets a
  name the server chooses, so the name says nothing about which members are there. A
  subscriber's subscription listing, and its `ETag`, change only with its own subscriptions, and
  are read through a per-subscriber index, so neither what it is shown nor the work taken to
  show it grows with how many subscriptions anyone else holds.
- Access grant/request IDs owned by someone else answer exactly like absent IDs for every
  method: a challenge if authentication is needed, otherwise `404`. Ownership is checked on
  a borrowed record; only a match is cloned. Subscription lookups do the same.
- Pass-through `SparqClient` and `Store` wrappers forward `lifecycle`, `exclusive`,
  `call_timeout`, and supported marker operations, including `reset_marker` with its lifecycle
  guard. Wrappers that support LWS startup also forward `begin_epoch`. The trait defaults refuse
  exclusive ownership and marker resets, and use the default call timeout. Generic
  `delete_resource` refuses marker operands, including the parent, before any backend call.
- Resource-linkset `OPTIONS` returns a fixed `204` for every caller; unsupported methods such as
  `POST` and `DELETE` return `405`. Both answer before authorization, existence checks, preconditions,
  or set-aside checks, with fixed `Allow`, `Accept-Patch`, and anchor `Link` headers and no
  backend reads. This also changes readers' answers: an absent target previously answered
  `404`, and a set-aside target `503`, for `OPTIONS`.
- Unconditional LWS data-resource `DELETE` by a caller whose unconstrained Delete grant applies
  but who lacks Read answers `204` for settled present and absent targets, and for an absent prior
  during an in-flight or set-aside create. This includes anonymous callers with a public Delete
  grant, before any authentication challenge. Read for an absent URI uses no stored metadata,
  so partial creates and orphan creator metadata cannot turn that `204` into `404`.
  A concurrent removal, including after the delete lock is taken, uses the settled-absent
  decision too: type-constrained Delete grants are refused and callers needing authentication
  are challenged without reading orphan metadata. A full set-aside budget instead returns `503` with
  `Retry-After`. A set-aside change to a previously present resource still returns `503` to an
  authorized caller. A set-aside parent container returns `503` for both a present and an
  absent child. An absent delete changes and announces nothing. An authenticated caller
  allowed both Delete and Read for absence retains `404`. Container deletion still requires Read. Residual: pending metadata
  on a present resource or Delete grants constrained by type or format can produce different
  answers from absence; those constraints are the caller's requested policy.
- Authorization computes applicable grant policies in memory first. With no applicable policy,
  an anonymous caller is denied without reading resource metadata. An authenticated caller's
  creator check parses only creator; without creator access it returns false even
  when unrelated metadata fields are malformed. Full metadata is parsed only for a policy.
  Residual backend work: an absent creator record costs one index lookup, while a present
  `.meta` record can also fetch its bytes. Keeping creator in the index row is deferred.
- Conformance-pinned residuals remain explicit:
  - LDP PUT returns `201` with Location for creation versus `204` for replacement:
    RFC 9110 section 9.3.4 and CTH `web-access-control/protected-operation/write-access-bob.feature`,
    "Bob can PUT fictive W inherited [201]".
  - POST into an existing unreadable container returns `201`; an absent container is refused.
    CTH `write-access-bob.feature`, "Bob can POST container no A", and Touchstone
    `core/data_resources#create-in-missing-container-404` pin this split. LWS create has the
    same split (an authorized absent parent is `404`).
  - LDP DELETE retains absent `401`/`403` versus present `204`: CTH `write-access-bob.feature`,
    "Bob cannot DELETE fictive W inherited [403]" and "Bob can DELETE plain W inherited".
  - Insert-only PATCH without Read answers `204` for both append and create. Creation
    needs container Append, whereas an existing document does not; CTH
    `write-access-bob.feature`, "Bob can PATCH rdf no A", pins the existing case.
    Types other than Turtle, N-Triples and N-Quads remain refused from index metadata.

- A resource's types come from two places, kept apart: `Link: <…>; rel="type"` headers and
  `<> a <…>` statements in Turtle content. A PUT replaces the content-stated types, and replaces
  the header-declared types only if it sends `rel="type"` headers of its own. Other Link
  relations change only with `Prefer: set-linkset`.
- Link relations, registered and extension (URI) alike, compare case-insensitively (RFC 8288
  section 2.1.2) wherever they are keyed, matched or searched: two spellings of one relation in
  a request's Link headers or a linkset are one relation, stored and served under the first
  spelling met with the targets of both, and a type search names it in any case.
- Every write and delete runs its store calls in a task that holds the resource's locks until
  the store answers, so a client that disconnects cannot release them early.
- A grant or subscription `DELETE` takes effect once its stored record is gone, even if cleaning
  up its bytes then fails.
- An access request notifies the owner through the bounded delivery queue. The lookup of the
  owner's inbox is shared and cached.
- The grant, request and subscription services are containers: their listings are
  negotiated (`lws+json`, `ld+json` or `json`), paged at the page size, and carry an ETag
  and `up`/`type`/`linkset` links. The linksets are read-only.
- **Type index** (`GET /.lws/types/index`) and **type search** (`QUERY /.lws/types/search`
  with an `application/lws-query+json` filter), both scoped to what the caller may read.
  A QUERY's filter is always its body; the `q` parameter only carries it on the `GET` page
  links. The filter is a JSON object (`{}` matches everything; an empty body gets `400`).
  Filter IRIs must be valid absolute IRIs (RFC 3987), or the filter gets `400`. A filter is at
  most 8 KiB, so that its page links fit a request head: a longer well-formed one (up to 32
  KiB) is too complex to answer (`422`), as one with too many groups is; a QUERY body past 32 KiB
  is refused as it is read, and a page link carrying a filter past 8 KiB, which this server never
  makes, gets `413`. Whether the caller may read a resource is decided before anything else
  is asked of it but its lock (a resource set aside gets the `503` below first, whoever
  asks): a document it may not read is passed over as one that is not there, with nothing
  asked of whether it is; a container it may not read is still listed (for what under it may
  be readable), its listing read and charged to the walk's budget as any is. When any listing,
  permission check or metadata read fails, the whole index fails with one generic `500` that
  names no resource; a resource whose access cannot be decided is passed over unless a grant
  names the caller itself for it (a grant to everyone does not count). So a resource whose
  metadata cannot be read, and which the caller could read only as its creator or through a
  grant to everyone, is left out of a `200` answer: a client should not take an index or search
  answer as proof that nothing else matching is there. Names of
  linkset records a listing holds are not followed and not charged to the walk's budget. Both carry an `ETag` of what they serve and
  answer `If-Match` / `If-None-Match` as a read does; a coded QUERY body gets `415`.
  While walking the storage they keep only what they return (a search its matches, the index
  its distinct types) and the walk's own state (the listing in hand and the members still to
  visit), at most 16 MiB in all; past that the request gets `507`. Each resource, and each
  container's listing, is read under that resource's lock, so a change in flight (a recursive
  delete part way) is waited out, never read half done. When the walk reaches a resource a
  stuck change is to (set aside), or anything is set aside while it walks (what it already
  visited included), the request gets `503` (`Retry-After`) at once, rather than waiting on
  it or answering an index that leaves out what is under it.

Conformance runs against the public suites; the scripts and the CI floor live in
`crates/sparq-lws-core/conformance/lws/` (`touchstone.sh <module>`, `lws-net.sh`,
`floor.json`) and run in `.github/workflows/lws-conformance.yml`.
The builtin LWS.net step checks exact test names against
`lws-net-expected-failures.json`, whose entries give a category and reason. An unlisted
failure, a listed test passing or missing, an unexpected total, or an unusable report fails
CI. Remove an entry when its test passes. The separate `tests.yaml` step keeps the harness's
own exit status.
Both Touchstone and the Solid CTH driver accept `PSS_SPARQ_BACKEND=durable` to test
an ephemeral `SOLID_SERVER_DATA_DIR` across graceful and idle hard-kill restarts.
See the [conformance harness guide](../../crates/sparq-lws-core/conformance/README.md#durable-restart-checks)
for the storage dependencies, byte/ETag checks and unchanged suite ratchets.
The same guide documents `run.sh --keep-earl` for native CTH reports with source
revisions, and `ldp.sh` for the archived W3C LDP suite's Basic and Direct probe runs.

## Native LWS request mapping

With `SOLID_SERVER_PROTOCOL=lws`, the library router treats each request path `P`
as relative to storage: its public resource or service URL is
`<SOLID_SERVER_BASE_URL-without-trailing-slash>P`. The root path `/` maps to
`<base>/`. The native binary preserves this mapping by default.

For an origin-only base (`https://storage.example` or `https://storage.example/`),
the request path reaches the native listener unchanged in either routing mode. For a path
base (`https://storage.example/alice` or `https://storage.example/alice/`), use
one of these setups. Both base spellings select the same storage root.

Before adding discovery rewrites to a prefix-stripping proxy, require distinct
public paths for origin discovery and storage resources. A discovery rule at
the same public URL takes precedence and makes the storage resource unreachable
there. If an existing deployment has overlapping paths, keep its current
prefix-stripping setup until you can use distinct public paths.

| Public request | Default, through a prefix-stripping proxy | Native mount (`SOLID_SERVER_LWS_MOUNT_BASE_PATH=1`) |
|---|---|---|
| `/alice` | Proxy returns `308 Location: /alice/`, preserving any query | Native returns the same redirect |
| `/alice/` | Proxy forwards `/` | Native forwards `/` to LWS |
| `/alice/child` | Proxy forwards `/child` | Native forwards `/child` to LWS |
| `/alice//child` | Proxy forwards `//child` | Native forwards `//child` to LWS |
| `/alice/alice/child` | Proxy forwards `/alice/child` | Native forwards `/alice/child` to LWS |
| `/alice/.lws/subscriptions/` | Proxy forwards `/.lws/subscriptions/` | Native forwards `/.lws/subscriptions/` to LWS |
| `/.well-known/lws-configuration/alice` | Proxy rewrites to `/.well-known/lws-configuration` | Native forwards `/.well-known/lws-configuration` to LWS |
| `/.well-known/oauth-authorization-server/alice` | Proxy rewrites to `/.well-known/oauth-authorization-server` | Native forwards `/.well-known/oauth-authorization-server` to LWS |
| `/child` or `/alice-other/child` | Proxy should reject outside its mount | Native returns `404` |

Native mount mode accepts `1`, `true`, `True`, or `TRUE` to enable it, and
`0`, `false`, `False`, or `FALSE` to disable it. Unset or empty is off by default;
whitespace is trimmed, and any other value (including `on` or `yes`) fails startup.
This switch configures the native LWS binary. Enable it for direct serving or
behind a proxy that preserves the full public path:

```sh
SOLID_SERVER_PROTOCOL=lws \
SOLID_SERVER_BASE_URL=https://storage.example/alice/ \
SOLID_SERVER_LWS_MOUNT_BASE_PATH=1 \
cargo run -p sparq-lws-core
```

Keep it unset behind a proxy that already strips `/alice`. The default native
listener never strips: a direct `/alice/child` request then maps to
`https://storage.example/alice/alice/child`. In native mount mode a stripped
`/child` request gets `404`; it is not retried as storage-relative. Each setup
strips once and preserves query strings, percent-encoded octets and every slash
in the remaining path, including immediately after the storage prefix.
The redirect happens before LWS handles the request. For the canonical root
`/alice/` without a query, an unauthenticated client can follow the challenge and
validate that the metadata's resource identifier matches the requested URL. The
proxy forwards that canonical request to upstream `/`. [RFC 9728 §3.3](https://www.rfc-editor.org/rfc/rfc9728.html#section-3.3)

Follow resource `Location` and service URLs exactly as advertised.

Serve protected-resource discovery at the origin, outside the storage mount.
Forward `/.well-known/oauth-protected-resource/alice/child` unchanged to the native
listener in either configuration. The LWS handler validates the storage scope.
For the storage root, use `/.well-known/oauth-protected-resource/alice/` with its
trailing slash. The native health probes `/livez` and `/readyz` are also at the
origin. Clients derive authorization-server discovery URLs by inserting the
well-known path before the issuer path. Use the exact configured issuer path
without its trailing slash in the two origin-level routes in the table. For a
prefix-stripping proxy with distinct paths, configure those two exact rewrites
alongside the storage mount and preserve any query. With a native mount, forward
those requests unchanged.
The metadata URLs under `/alice/.well-known/` also work through the storage mount,
which serves the advertised JWKS and token endpoints. [RFC 8414 §3.1](https://www.rfc-editor.org/rfc/rfc8414.html#section-3.1)

In native mount mode, after stripping the prefix, paths starting with
`/.well-known/oauth-protected-resource` and paths containing literal or
percent-encoded dot segments return `404`.

When enabling the native mount, use an absolute HTTP(S) base URL with a host and
omit user information, query and fragment. The mount path may contain valid
percent-encoded octets and inner slashes. Use a single leading slash and avoid
literal or percent-encoded dot segments. The native mount reserves `/livez`,
`/readyz`, `/.well-known` and the `/.well-known/oauth-protected-resource` namespace
at the origin. It also rejects a base if an origin-level issuer discovery URL would
occupy a storage resource path. The binary validates mount bases before provisioning
the LWS root and services. A Rust proxy can use the same validation by calling
`lws::native_routing::prepare_lws_mount(base_url, true)` and discarding the
returned mount function.

The library router stays storage-relative; native integrations opt in through
`lws::native_routing::mount_lws_router(app, base_url, enabled)`.
Use `lws::native_routing::prepare_lws_mount(base_url, enabled)` to validate before
building the router. Register any custom services in the `ServiceCatalog` and
attach their storage-relative routes to the LWS router before applying the mount.
The mount rewrites the request path before the LWS router matches these routes.
Apply storage-scoped `Router::route_layer` middleware to the inner router after
registering its routes and before mounting. An enabled mount with a non-root
base path returns a router with only a fallback. Calling `Router::route_layer`
directly on that router panics.
Use `Router::layer` on the mounted router for middleware that should also run
on its fallback.
`lws::native_routing::parse_mount_base_path(value)` parses the optional switch
using the accepted values above and returns an error for an unrecognized value.

## Follow the normative specs, not this server

Several behaviours here implement an external specification, and **the spec is the
contract** — where this server and the spec disagree, treat the spec as right and the
server as the defect. Write integration code against the spec, and pin the same revision
the server pins:

- **Solid-OIDC access tokens and DPoP proofs**: baseline verification on the normal
  cache-miss path is delegated to the pinned
  [`solid-oidc-verifier`](https://github.com/jeswr/solid-oidc-verifier) git dependency
  (see `crates/sparq-lws-core/Cargo.toml` for the exact revision), so what a token or
  proof must look like is whatever that revision enforces. Delegated is not
  pass-through, though, and integrators should know the two places this crate
  participates. On a **verified-token-cache hit** the token signature and claims are not
  re-verified (they were checked once on the miss, and the entry is keyed by the token
  and expires at `min(token exp, a shorter validation-freshness TTL)`), while the fresh
  DPoP proof is verified locally on every request — proof signature, `htm`/`htu`/`iat`,
  `ath`, the `jti` replay mark against the same shared replay store, and the `cnf.jkt`
  binding — orchestrated from the verifier's own public primitives
  (`crates/sparq-lws-core/src/auth_cache.rs`). Residual: `htu` is compared after
  normalising both URLs, as RFC 9449 calls for, by parsing and serialising them with
  `url::Url::parse` (WHATWG URL parsing): that resolves `%2E%2E` as a dot segment (the RFC 3986
  §6.2.2 syntax-based normalisation) and also takes a backslash as a slash (from the WHATWG
  parser, not RFC 3986), so a proof made for `GET /x` also verifies for `GET /alice/%2E%2E/x`, a request the server answers for that literal stored key
  (readable when a key was stored under it before writes refused one). This is the spec's
  comparison; the proof's single-use `jti` limits it to one request. Separately, the
  server layers **opt-in** proof-of-possession tiers on top of an already-verified token:
  RFC 8705 mTLS cert-bound tokens, and DPoP-SK below. Both are off by default
  (`crates/sparq-lws-core/src/auth.rs`).
- **DPoP-SK**, the sender-key proof-of-possession tier, follows the
  [DPoP-SK profile](https://jeswr.github.io/dpop-sk-spec/). The spec's Appendix-A worked
  example is executed as a test vector in `crates/sparq-lws-core/src/pop/sk/derive.rs`, so
  a drift between the spec's derivation and this implementation fails a test rather than
  going unnoticed. Derive session keys per the spec, not by reading the Rust.
- **WAC**, **LDP**, and the **Solid Protocol** govern the access-control and resource
  surfaces above; the sections of this skill describe how this server exposes them, not
  what they require.

For the design decisions behind the identity host, the in-process engine backend, the
public-read fast path, and the existence-non-disclosure guards, read
[`research/lws-design-records.md`](../../research/lws-design-records.md). It is
reconstructed from the code and cites it line by line; it also maps the source-repo
`decisions/` and `docs/design/` paths that this crate's doc-comments still reference.

## Operational checks and boundaries

- `GET /livez` and `GET /readyz` are unauthenticated probes. `/readyz` answers `503` once the
  embedded store has stopped serving until the process restarts (a failed durable write, or a
  compaction whose directory swap could not be recovered); `/livez` still answers `200`. A resource whose graph cannot be opened from disk fails only
  the requests that need it, with a `5xx`, and does not change readiness.
- Do not expose the development seed modes or loopback auth escape hatch in
  production.
- Scale authenticated instances with a shared replay store only via the
  default-off `redis-replay` feature and
  `SOLID_SERVER_REPLAY_REDIS_URL`; otherwise DPoP replay state is
  per-instance.
- Before exposing the server, read [limits, timeouts and caches](references/limits-and-tuning.md):
  concurrency, request size and time, rate per client address, connections, TLS resumption and
  proof of possession, each with its default. Two of them depend on the deployment. The rate limit
  does nothing behind a proxy until `SOLID_SERVER_TRUSTED_PROXY` is set, and the limits on
  connections need in-process TLS.
- Use `skills/usage-control-policy/SKILL.md` for the default-off
  `odrl-authz` read/query gate.
- Use `skills/access-control/SKILL.md` § *LWS-server admission seam* for the
  default-off `trust-graph` feature. It adds the library function
  `authz::trust_admit::trust_admit_verdict`, which is deliberately not wired
  into the request pipeline, so enabling it changes no request's outcome.

## Optional versions and trash

`SOLID_SERVER_VERSIONS=1` and `SOLID_SERVER_TRASH=1` enable the services in either protocol; both default to unset (off). `SOLID_SERVER_VERSIONS_MAX` defaults to `20` retained states per resource. `SOLID_SERVER_VERSIONS_RETENTION` and `SOLID_SERVER_TRASH_RETENTION` default to `P30D` and accept positive day/time XSD durations. An HTTP index with either service enabled is refused at startup. Trash covers data resources and LWS container deletes with `Depth: infinity`. Each recursive delete creates one browsable trash member. Restore returns its whole subtree to the original URLs, including containment, metadata and retained versions. Each restored resource and container gets a fresh live modification time. Content ETags and retained version dates stay unchanged. Deleting an empty container without that header remains permanent.

History follows the resource through trash. Solid restore also requires Write on the target; LWS subtree restore locks each target and the original parent. `Store::change_subtree` and `SparqClient::change_subtree` commit a captured `history::Subtree` with `SubtreeOp::Trash`, `Restore` or `Purge` in one index transaction. A data document ending in `.acl` or `.acr` anywhere in the subtree causes `409 Conflict` and leaves the entire tree in place. Containers such as `reports.acl/` and `reports.acr/` can be moved. In a trash listing, follow `up` to the containing folder or the trash collection. Data items include their media type in `format`. During a concurrent restore or purge, a folder GET returns the complete listing or `404`. LWS version listings read the retained and live states under the same resource lock. A subtree purge records reclaimable keys atomically. History sweeps retry pending keys in bounded batches after normal expiry. LWS startup also resumes cleanup.

POST to the trash endpoint with `{"resource":"<absolute-resource-URL>"}` moves a resource to trash and returns `201 Created` with the member URL in `Location`. DELETE-to-trash remains available. In LWS mode it returns a bare `204 No Content`, including for a caller with Delete but without Read; a settled-absent DELETE for that caller has the same response. POST retains its member `Location` response. POST with `{"restore":"<trash-member-URL>"}` restores; provide exactly one of `resource` or `restore`. Enabled services advertise `ssd:Versioning` / `ssd:Trash`; the version service has an IRI endpoint and a separate literal `ssd:listingTemplate`. RDF listings use the IANA `original` relation.

See [version/trash requests, authorization, retention and storage API](references/history.md) for routes, catalog terms and client restore examples.

Encrypted retained bodies use the original resource's pod scope for cached and
decoded reads. Cloning or encrypting a `CompositeStore` preserves its history settings
and shared lifecycle lease.
