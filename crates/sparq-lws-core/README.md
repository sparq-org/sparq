<!-- sq-gg0qq.2: imported from jeswr/solid-server-rs@1e555b10 (see epic sq-gg0qq). -->
# sparq-lws-core

> **EXPERIMENTAL** — a parallel-track Rust implementation of a Solid/LDP (Linked Web
> Storage) server. It does **not** replace the TypeScript prod-solid-server. Imported
> whole from [jeswr/solid-server-rs](https://github.com/jeswr/solid-server-rs)
> (rev `1e555b10`); the 3-way lws-core / lws / solid-server split is a later bead.

SPARQ holds RDF and WAC metadata. The byte plane supports memory, filesystem and optional object storage. The server supports Solid-OIDC and DPoP via the pinned [solid-oidc-verifier](https://github.com/jeswr/solid-oidc-verifier), mTLS, DPoP-SK and WebSocketChannel2023 over a hardened hyper/axum transport.

## 🚀 Quickstart

```bash
cargo run -p sparq-lws-core   # In-memory store, plain TCP
cargo test -p sparq-lws-core  # Default features, including the in-process engine
# Core Solid tier: engine-free and `/sparql` compiled out
cargo test -p sparq-lws-core --no-default-features
SOLID_SERVER_RECONCILE_INTERVAL_SECS=3600 cargo run -p sparq-lws-core  # periodic orphan sweep
```

The binary reads `SOLID_SERVER_*` / `PSS_*` environment variables for the bind address, TLS PEM paths, backend and seeding. See the module docs on `src/main.rs`. `SOLID_SERVER_RECONCILE_INTERVAL_SECS` is unset by default; a positive integer enables one periodic orphan sweep (unchanged one-hour grace period); invalid or zero fails boot. With `SOLID_SERVER_TRASH=1`, LWS `DELETE` with `Depth: infinity` moves a subtree to one trash member. `Store::change_subtree` commits containment, the parent listing date, resource metadata and retained versions together on memory and embedded indexes. Restore uses the original URLs and refreshes live modification times while preserving content ETags and retained version dates. A subtree purge records unreferenced blob keys in the same transaction. History sweeps and LWS startup resume interrupted cleanup. These operations also work with the shared index used for periodic reconciliation and encrypted storage. See the [history service reference](../../skills/solid-lws-server/references/history.md).

**`SOLID_SERVER_SEED_DEMO`** (default OFF, `1|true|TRUE|True` only) opt-in-seeds the `research/lws-demo-architecture.md` §3.2 public demo: `/playground/` writable by any *authenticated* agent, anonymous read-only, `acl:Control` granted to nobody — so visitors are not isolated and can overwrite/delete each other's resources (disclosed in the seeded `/README`). It normally requires `PSS_SPARQ_BACKEND=memory`; the escape hatch `SOLID_SERVER_ALLOW_SEED_NONMEMORY=1` permits it on **any** non-memory backend, intended for an *ephemeral* embedded test instance — the server does **not** verify ephemerality, so it is not memory-only in the enforced sense. API break: `seed::DEMO_USER` + `DemoFixtures::{pod, welcome_doc, owner}` removed, `DemoFixtures::playground` moved `/demo/playground/` → `/playground/`, `DemoFixtures::readme` added.

## Native storage lifecycle

`SOLID_SERVER_DATA_DIR` (default unset) implies `PSS_SPARQ_BACKEND=embedded`, opens a durable index at `<data>/index` and `FsBlobStore` at `<data>/blobs`, and conflicts with `SOLID_SERVER_SPARQ_DIR` or another explicit backend. `embedded-sparq` is required (default-on); `blob-fs` is required unless an object URL is set. Missing features refuse boot. The legacy directory setting keeps existing-snapshot behavior and its durability guard; a directory-backed index opened through that path also compacts on graceful shutdown.

`SOLID_SERVER_BLOB_URL` (default unset) selects `ObjectBlobStore::from_url` instead of filesystem bytes while keeping `<data>/index`. It requires `SOLID_SERVER_DATA_DIR` and the default-off `blob-object` feature; a set URL without that feature errors at startup. Supported schemes are `file://`, `s3://`, `az://`, `gs://`; enable `sparq-lws-blob-object/aws`, `/azure`, or `/gcp` for cloud providers. Use a dedicated local object directory. `file://` is for development and restart tests, with no crash-durability guarantee.

`SOLID_SERVER_BLOB_OPTIONS` (default unset, empty map) is a JSON object of provider option names to string values, requiring `SOLID_SERVER_BLOB_URL`. Unknown keys fail startup. Use explicit options (for example `aws_endpoint`, `aws_region`, `aws_access_key_id`, `aws_secret_access_key`, `aws_session_token`) or provider-default credential discovery. URL user information, queries and fragments are rejected. Diagnostics omit the URL and option values; options are never recorded in the marker. See the [object storage reference](../../skills/solid-lws-server/references/blob-object.md) for examples.

Boot atomically publishes and syncs `format.json` (`schema=1`, `index.major=1`, `blobs.major=1`) before creating either plane; content without a marker or an incompatible marker refuses boot. Object storage adds `blobs.backend="object"` and `blobs.url` with the exact configured URL. Legacy markers without a backend mean filesystem blobs. Reopening with a different backend or URL refuses before either plane opens; a location change requires migration. Provider options may rotate but must continue to address the same namespace. The index opens before blob construction; its `index.lock` + `index/sparq.lock` guard the data root. `SOLID_SERVER_WAIT_FOR_LOCK_SECS` (default `0`, non-negative integer seconds) retries index contention with backoff, then names the lock path; other errors fail immediately.

Durable blobs with an ephemeral index refuse boot unless `SOLID_SERVER_ALLOW_INCONSISTENT_DURABILITY=1` (default unset); a durable index with ephemeral bytes always refuses. By default SIGTERM and Ctrl-C stop reconciliation, end re-encryption before its next body or cleanup and drain listeners for at most ten seconds before actor compaction. A compaction failure logs an error and exits non-zero with recovery data retained. Final client drop joins the actor and releases the lock. Checkpoints can upgrade the index manifest. With the outside lock held, shutdown compaction packs eligible small named graphs in a clean restored index. Keep a backup before upgrading. See the [native storage guide](../../skills/solid-lws-server/references/native-storage.md) and [storage format guidance](../../skills/data-formats/named-accessors.md#durable-layout-and-journals). On Unix, the server creates [owner-only storage directories](../../skills/solid-lws-server/references/native-storage.md#owner-only-storage-directories) and warns at boot when other users can access the data directory.

For [single-writer handover](../../deploy/lws-handover.md), set `SOLID_SERVER_DRAIN_ON_SIGTERM` to `1` or `true` (default off) or configure `SOLID_SERVER_DRAIN_TOKEN` (default unset, at least 32 characters) and send `POST /admin/drain` with that operator bearer token over TLS or loopback. Acceptance returns 202. Readiness drops to 503 and reconciliation, re-encryption and key rewrap stop at once. Reads continue while admitted requests finish, collaboration rooms store accepted edits and the index compacts. New mutations, `POST /admin/snapshot` and the `/admin/crypt/*` routes get `503 application/problem+json` with `Retry-After: 2`. A client that stops sending or reading [cannot hold the lock](../../skills/solid-lws-server/references/native-storage.md#time-limits). The waiting replacement starts serving and reconciling only after the old writer releases its locks and the new listener is ready. Rust hosts can use [`drain::Drain`](../../skills/solid-lws-server/references/native-storage.md#drain-and-handover) for the same lifecycle.

### Native encryption and key rotation

| Variable | Default | Effect |
| --- | --- | --- |
| `SOLID_SERVER_CRYPT_PROVIDER` | `none` | `local`, `aws-kms` and `azure-kv` require `--features crypt`, `crypt-aws-kms` and `crypt-azure-kv`, and upgrade the blob format to major 2. The cloud key settings are in the [encryption reference](../../skills/solid-lws-server/references/blob-encryption.md). |
| `SOLID_SERVER_CRYPT_LOCAL_KEK_FILE` | unset | Required active KEK for `local`, exactly 32 raw bytes with no group or other permissions. |
| `SOLID_SERVER_CRYPT_LOCAL_PREVIOUS_KEK_FILE` | unset | Optional unwrap-only KEK for `local` during rotation, same file requirements. |
| `SOLID_SERVER_CRYPT_POD_SCOPE` | unset | Fixed Solid identity, otherwise the first path segment of the full URL, including any base prefix. LWS and subscriptions use the storage root. |
| `SOLID_SERVER_CRYPT_DEK_TTL_SECS` | `600` | Nonnegative cache lifetime in seconds. Zero expires immediately. |
| `SOLID_SERVER_SPARQ_WAL_COMPACT_BYTES` | `268435456` (256 MiB) | Byte threshold for root and named graph WALs combined, checked once per minute, with or without encryption. At the threshold the running server folds single graphs, the largest log first, and serves requests in between. `0` runs no check. Shutdown still rewrites the whole index. See the [native storage guide](../../skills/solid-lws-server/references/native-storage.md#durability-and-shutdown). |

Authenticated root writers can POST `/admin/crypt/rotate-dek?pod=…` for new writes and `/admin/crypt/reencrypt?pod=…` for background migration. Native startup on an exclusive index and each migration pass resume blob cleanup even with history off. The server log reports the start and the complete or incomplete end of each pass. A pass logged as complete leaves no plaintext body of that pod in the blob store. Repeat incomplete passes after writes settle, holds end or storage recovers. Remove online snapshots taken before encryption and restart first: they keep plaintext and cannot be restored any more.
To move to another KEK, restart with both keys configured, POST `/admin/crypt/rewrap` and remove the previous setting after it has succeeded. KMS key rotation needs no action, and a new Azure key version only the POST. Preserve the previous key for backups and online snapshots made before the rewrap, and both for those made during rotation. See the [operator procedure and Rust API](../../skills/solid-lws-server/references/blob-encryption.md#rotation-and-recovery).

Encrypted bytes are protected on lost or stolen volumes and snapshots and from storage admins and cloud or backup operators with byte-plane access but no key grant. Root on the running host can read memory and the mmap'd index. **The sparq index holds RDF in plaintext on disk and requires a CMK-encrypted block volume (EBS, Azure Disk or dm-crypt).** Application-level index encryption is research (#2567). Equal plaintext and media types can yield equal ETags across pods. Stored inserts use opaque tags.

Set `SOLID_SERVER_SNAPSHOT_TOKEN` (default unset, nonempty visible ASCII without spaces) with `SOLID_SERVER_DATA_DIR` to enable `POST /admin/snapshot` in either native protocol. Other methods at that path still use the resource router. Send `Authorization: Bearer <token>` and keep the `timestamp` string from the `201` JSON response. Stop the server before running `sparq-lws-core restore-snapshot <timestamp>` with the same storage settings. Restore checks that each filesystem blob is a readable regular file. On an object backend a snapshot's key list is stored in the blob store before the snapshot is published, and `sparq-lws-core forget-snapshot <timestamp>` removes the list of one that you moved away. With `crypt`, `EmbeddedSparqClient::into_restore_image` retains saved keys for reads and the next write uses a fresh key. See [online snapshots and blob retention](../../skills/solid-lws-server/references/native-storage.md#online-snapshots).

## 📦 Native container image

<!-- sq-lmz40: native image contract; distinct from the wasm/npm development host. -->

Release tags publish `ghcr.io/sparq-org/sparq-lws-core` for `linux/amd64` + `linux/arm64`; pin an immutable `X.Y.Z` tag (also `X.Y` / `latest`).
It binds `0.0.0.0:3000` via `SOLID_SERVER_BIND`, runs as uid/gid **65532**, serves unauthenticated `GET /livez` + `GET /readyz`, and enables no auth bypass or dev escape hatch; other `SOLID_SERVER_*` / `PSS_*` settings pass through. Its `deploy` build feature has every option of the deployment guides: object storage (S3, Azure, Google Cloud), encryption with a local, AWS KMS or Azure Key Vault key, read replicas and shared Redis replay protection. These options stay off until configured. The image also enables CRDT sync through the `crdt-sync` feature included in `deploy`. Its sync routes need no separate setting. For ACP, build the server separately with the `acp` feature.

```bash
VERSION=0.1.0   # the release to deploy
docker run --rm --name sparq-lws-core -p 127.0.0.1:3000:3000 \
  -e SOLID_SERVER_BASE_URL=https://solid.example \
  -e SOLID_SERVER_TRUSTED_ISSUER=https://idp.example/realms/solid \
  "ghcr.io/sparq-org/sparq-lws-core:${VERSION}"
```

**Required production configuration:**

- Set `SOLID_SERVER_BASE_URL` to the public `https://` base URL and set `SOLID_SERVER_AUDIENCE` only if the token audience differs. An origin-only LWS base works directly. For `https://storage.example/alice` or `https://storage.example/alice/`, use the default mode with a proxy that strips `/alice` once and preserves the full suffix and query, or enable `SOLID_SERVER_LWS_MOUNT_BASE_PATH=1` and forward the full path. In both setups, the public `/alice` returns `308` to `/alice/` with its query preserved, and `/alice/` reaches the LWS router as `/`. Keep origin discovery paths distinct from public storage resource paths, since a discovery rewrite at the same URL takes precedence. Keep existing prefix stripping for overlapping deployments until the paths are distinct. Both setups pass origin-level protected-resource discovery paths unchanged. For distinct paths, a prefix-stripping proxy rewrites the two exact issuer-scoped discovery URLs to their origin-only upstream paths. Native mount mode accepts both directly and validates the base before provisioning. Metadata, JWKS and token URLs under `/alice/.well-known/` use the storage mapping. Rust integrations register storage-relative routes and apply `Router::route_layer` before mounting, and use `Router::layer` on the mounted router to cover its fallback. See the routes and switch values in [native LWS request mapping](../../skills/solid-lws-server/SKILL.md#native-lws-request-mapping).
- **TLS:** terminate at a trusted proxy (keep the container port private), or mount PEMs
  and set both `SOLID_SERVER_TLS_CERT` + `SOLID_SERVER_TLS_KEY` (setting one fails boot;
  uid 65532 must read them).
- **Auth:** `SOLID_SERVER_TRUSTED_ISSUER` = the production Solid-OIDC issuer. DPoP,
  HTTPS-only WebIDs, anonymous-mutation rejection, and strict WebID↔issuer checks are on
  by default — never set `SOLID_SERVER_ALLOW_LOOPBACK`, the seed vars, or
  `SOLID_SERVER_BIDIRECTIONAL=off`; access stays WAC-controlled.
- **Storage:** the default `memory` (and `embedded` without a directory) is ephemeral. Set `SOLID_SERVER_DATA_DIR` to a mounted data root to persist both the index and resource bytes; see the storage lifecycle above and [running durably in a container](../../skills/solid-lws-server/SKILL.md#running-durably-in-a-container) (volume, Helm, block storage, one replica). The `http` backend is not in the image.

## ✨ Features

- **LDP surface** — containers + RDF/non-RDF resources, conditional requests, `Content-Range` reads, Turtle / JSON-LD conneg (oxrdf/oxttl/sparq-jsonld) honouring the JSON-LD `profile` parameter (expanded / compacted forms echoed in `Content-Type`; compaction is local and context-free — nothing fetched).
- **Access control** — WAC (`acl:`) evaluated against the SPARQ-authoritative store, with an ACL decision cache; public-read fast path. The `acp` feature (off) adds Access Control Policy, which `SOLID_SERVER_ACCESS_CONTROL=acp` selects instead: `sparq-solid` decides by `.acr` documents ([reference](../../skills/solid-lws-server/references/access-control-policy.md)).
- **WAC-scoped query endpoint** — default-on, query-only `GET`/`POST /sparql` for SELECT, ASK, and CONSTRUCT. Each request rebuilds a named-graph-per-readable-resource dataset; the default graph is empty and unreadable resources never reach the query engine, and a failed read fails the query. Queries are [bounded](../../skills/solid-lws-server/references/query.md#one-generation-within-bounds), and writes proceed while one evaluates.
- **Auth** — Solid-OIDC access tokens + mandatory DPoP, verified-token cache, tiered PoP: RFC 8705 mTLS cert-bound tokens and HKDF/HMAC DPoP-SK attestation.
- **Storage seams** — `Store` / `SparqClient` / `BlobStore` traits: the default-enabled in-process engine (`PSS_SPARQ_BACKEND=embedded` or `SOLID_SERVER_DATA_DIR`), opt-in live SPARQ HTTP client, and filesystem blobs with immutable opaque keys. An unconfigured boot uses the in-memory double. Insert-only PATCH without Read uses `Store::create_in_container_if_absent` and `SparqClient::create_child_if_absent` for atomic child creation. `SparqClient::fold_successor` gives a pending append one retry against the current key after a direct fold. See [stored inserts](../../skills/solid-lws-server/SKILL.md#stored-inserts).
- **Notification observability** — process-wide backlog-overflow totals are available through `notifications::ws::NotificationMetrics::snapshot()`. Subscribe and receive are WAC-gated per resource (re-checked before every frame; see the SKILL).
- **Transport hardening** — HTTP/2 rapid-reset and HTTP/1 slowloris guards (explicit header-count, aggregate-byte, and slow-header timeout bounds); request timeouts, body limits, per-connection max-requests, rate limiting, and overload shedding.
- **LWS 1.0 mode** — `SOLID_SERVER_PROTOCOL=lws` serves W3C Linked Web Storage (`src/lws/`, skill § *Run the LWS 1.0 protocol*, [`conformance/lws/`](./conformance/lws)).
- Cargo features:
  - Native blob stores use `blob-fs` (**default-on**) for the async [filesystem adapter](../sparq-lws-blob-fs) or `blob-object` (**default-off**) with `SOLID_SERVER_BLOB_URL`. Both require the data-directory lock from before open until drop.
  - `embedded-sparq` (**default-on**, sq-gg0qq.3) — the first-class in-process SPARQ engine backend (in-workspace path deps on `sparq-core`/`sparq-engine`); `--no-default-features` builds the engine-free profile.
  - `sparql-endpoint` (**default-on**, sq-r1ei8) — query-only endpoints: `/sparql` under WAC in Solid mode and `/.lws/sparql` under LWS Read rules; internal Store methods remain independent.
  - `http-sparq` (off) — the remote SPARQL-over-HTTP backend (`PSS_SPARQ_BACKEND=http`) for a shared-service deployment. See the [HTTP storage contract](../../skills/solid-lws-server/SKILL.md#choose-a-data-backend) for writer epochs, fencing, and completion evidence.
  - `http3` (off, sq-oprna.2) — with the TLS PEM variables configured, also serve
    the same hardened LDP router over HTTP/3 on UDP at the resolved `SOLID_SERVER_BIND`
    address+port; TCP stays HTTP/2 + HTTP/1.1 (and WS).
  - `redis-replay` (off) — a shared Redis-backed DPoP `jti` replay store for horizontally-scaled deployments.
  - `authn-ssi` + `authn-openid` (**default-on**) and `authn-saml` (off) — the LWS 1.0 authorization server's authentication suites, each its own `sparq-lws-authn-*` crate implementing `sparq_lws_authn::Suite`; `SOLID_SERVER_LWS_AUTHN` picks among those compiled in.
  - `odrl-authz` (off, sq-elg47) — the native ODRL policy gate seam on the
    read/query path (`authz::odrl`, via `LdpState::set_odrl_gate`; deny-overrides /
    permit-extends over the WAC decision, fail-closed).
  - `trust-graph` (off, sq-hed3q) — the LIBRARY-only trust-graph admission seam (`authz::trust_admit`); NOT handler-wired. Research prototype (sq-qhy4).

## 📚 Learn more

- Usage: [`skills/solid-lws-server/SKILL.md`](../../skills/solid-lws-server/SKILL.md). Authorized dataset rewrites retain query VERSION announcements. Unknown or incompatible labels return a bad-request error before evaluation; see the [EBV dialect contract](../../skills/sparql-query/ebv-dialects.md).
- Design records: [`research/lws-design-records.md`](../../research/lws-design-records.md) — the in-repo home for this crate's migrated `decisions/` + `docs/design/` estate (sq-gg0qq.10), reconstructed from the code. Doc-comments here cite that record by section; where a source-repo path is still named it carries its `RSS`/`PSS` namespace (§2), and §1 maps every source path to its in-repo home. `bench/` stays in the source repo.
- Specification estate (what this crate is pinned to, and what is still UNRESOLVED — issue #4971): the crate-level rustdoc, `cargo doc -p sparq-lws-core --open`.
- Normative specs — the spec is the contract, not this implementation: [DPoP-SK](https://jeswr.github.io/dpop-sk-spec/), implemented here in `src/pop/sk/` against that profile (its Appendix-A worked example runs as a test vector); and the pinned [solid-oidc-verifier](https://github.com/jeswr/solid-oidc-verifier), which owns baseline (cache-miss) Solid-OIDC token + DPoP proof verification. On a verified-token-cache hit `src/auth_cache.rs` re-verifies the fresh proof locally — signature, `htm`/`htu`/`iat`, `ath`, `jti` replay, `cnf.jkt` binding — built from the verifier's own public primitives and its shared replay store, so that path is security-sensitive code to audit here.
- Solid CTH conformance: [`conformance/`](./conformance) — opt-in lane; the score is generated + ratcheted, never committed prose (sq-gg0qq.7).
- Related crates: [`sparq-solid`](../sparq-solid) (Solid protocol pieces), [`sparq-server`](../sparq-server) (the SPARQL endpoint it can delegate to).

## License

MIT OR Apache-2.0 — see LICENSE-MIT and LICENSE-APACHE in this directory.
