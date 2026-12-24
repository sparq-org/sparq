# Native blob encryption integration

Build with `cargo build -p sparq-lws-core --features crypt` and set
`SOLID_SERVER_CRYPT_PROVIDER=local`. The native runtime wraps the selected blob
backend in one shared decorator per exclusive index. The default provider `none`
preserves plaintext writes and needs no encryption build feature. Both ephemeral
and data-directory backends support local encryption; only a data directory
preserves bytes and wrapped keys across restart. The wasm graph excludes `crypt`.
The envelope uses the `e1` format from
[sparq-lws-crypt](../../../crates/sparq-lws-crypt/README.md).

| Setting | Default | Effect |
| --- | --- | --- |
| `SOLID_SERVER_CRYPT_PROVIDER` | `none` | `none` preserves plaintext writes; `local` enables envelopes; `aws-kms` and `azure-kv` refuse startup as “not built”. |
| `SOLID_SERVER_CRYPT_LOCAL_KEK_FILE` | unset | Required by `local`: exactly 32 raw bytes in a regular file with no group/other permissions, such as `0600`. |
| `SOLID_SERVER_CRYPT_LOCAL_PREVIOUS_KEK_FILE` | unset | Optional previous local KEK for unwrap during rotation, with the same file requirements. |
| `SOLID_SERVER_CRYPT_DEK_TTL_SECS` | `600` | Non-negative integer seconds (`0` expires immediately) for all unwrapped keys, including the current write key; expiry unwraps the existing key and skips its unused reservation. |
| `SOLID_SERVER_CRYPT_POD_SCOPE` | unset | Non-empty fixed Solid pod identity; otherwise Solid uses the first path segment. LWS uses the storage root. |

Only provider `local` reads the KEK, TTL and scope settings. A missing or invalid
KEK file aborts startup. Boot checks every record's provider and local KEK identity,
then unwraps one existing DEK plus every current DEK,
without repeating the probe if it is current. Pod pointers are built from records
without unwrapping other keys; those keys unwrap on first read through the shared
TTL cache and single-flight. A record outside the configured set of KEKs returns
`WrongKek` (reported as `wrong KEK`), including when only retired records remain.
Back up the KEK before enabling encryption.

The library assembler is `CompositeStore::encrypt_blobs(provider, scheme, options)`.
Assembly starts with an empty body cache, preserving its capacity, so existing
bodies pass through the selected decoder. `CryptOptions::default()` uses the
default TTL and a monotonic clock; callers can
set `ttl` and inject a `CryptClock`. The protocol scheme is the fixed string `lws`
or `solid` and forms part of the wrapping context. Subscription-pool records
use their storage root even with a fixed Solid scope override. Changing a record's context
prevents unwrapping.
Native LWS scope is the full configured storage URL, including a path prefix.
For library assembly, select `BlobScopePolicy::LwsStorage(BlobScope(root))` before
`encrypt_blobs` to supply that root explicitly; `BlobScopePolicy::Lws` infers the origin.

Resource reads compare the DEK record's pod with the requested resource's pod
after opening the envelope. A mismatch returns an error without returning bytes.
The body cache stores the pod authenticated for each entry; a lookup from another
pod returns an error and evicts the entry. Inserting a DEK sweeps expired cached
keys; active key flights keep their shared slots.
Completed failed lookups release idle key and pod slots. Unscoped `get` opens
using the blob key and the wrapped record's context; resource callers use
`get_scoped` to provide the pod for the additional comparison.
Parsed ACL entries additionally track the blob pointer read for that parse. Both
authorization paths re-read a changed pointer through the store, including when
the ETag is unchanged. The encryption decorator forwards scoped operations to
the wrapped byte backend.

Reinstate restores a held record only to its original resource. This integrity
rule applies with or without `crypt`: the held directory's metadata stores the
original IRI in its entity-tag field, while each child hold keeps its holder in
its own entity-tag field. An older held directory with no recorded original IRI
cannot be reinstated and returns a clear storage error; its holds can still be
released. Same-resource reinstatement preserves the held bytes and validators.

Wrapped keys live in index records below `urn:x-sparq-lws:data-keys/`, with empty
blob pointers, following the internal hold-record pattern. Each record's metadata
holds a JSON value containing `dek_id` (lowercase hex), `wrapped` (the byte array
from `WrappedKey::to_bytes()`), `pod`, `scheme`, `reserved_seals` (integer),
`created` (Unix seconds), and `current` (boolean). These are internal persistence
fields, not HTTP representations. HTTP projections of the reserved key namespace
return 404 for authenticated and anonymous resource requests. The native library requires an exclusive index
and one shared decorator per index. A retired key stays available for reads.
Rotation retires the old record before publishing a new current record; a stop in
between can leave no current key, and the next writer creates one.

The first encrypted data-directory open atomically changes `format.json` to
`"blobs":{"major":2,"encryption":"envelope-v1"}`. This
is a one-way major transition: older binaries accept only blob major 1, preventing
them from serving ciphertext as plaintext. Opening a major-2 directory with
provider `none` refuses startup. Additive migration leaves older plaintext
bodies readable and encrypts all subsequent body writes. `BlobStore::requires_envelope()`
selects `e1-` body keys, retaining any `$pool$` marker; the encryption decorator
requires those keys for scoped writes. Bodies written with encryption enabled
must be envelopes; non-envelope bytes for them are refused, including after
restart. Legacy `b1-` bodies keep their existing read behavior. The marker upgrade runs with the index
lock held, after key validation and before any encrypted body can be published.
It uses a temporary file, file sync, rename and directory sync. Fresh marker
publication never replaces an existing marker; waiting boots revalidate after
acquiring the index lock. Reopening major 2 preserves the marker. Do not edit
the marker back to major 1 or remove it to bypass these guards.

## Rotation and recovery

The native `crypt` build reserves the following paths relative to the storage root.
All require authenticated storage-root Write in Solid or storage-root Modify in
LWS. Keep these permissions restricted to operators. Use the normal protocol
credentials. An admin response never includes resource bytes or index rows.
An authorized request without an encrypted store returns 404. Concurrent
maintenance requests return 409 while one job is in progress.

| POST path | Effect |
| --- | --- |
| `/admin/crypt/rotate-dek?pod=https%3A%2F%2Fpods.example%2Falice%2F` | A 204 means subsequent seals use a new DEK. Old snapshots stay readable. Repeating rotation creates another key. |
| `/admin/crypt/rewrap` | A 204 means every current and retired DEK is wrapped under the active KEK. No resource blob is read or rewritten by the key operation. |
| `/admin/crypt/reencrypt?pod=https%3A%2F%2Fpods.example%2Falice%2F` | A 202 accepts a background pass. Inspect server logs for incomplete passes. Repeat after an interruption or concurrent changes. |

Supply exactly one `pod` field for the two per-pod operations. Use the first
segment URL including its trailing slash for Solid, the exact configured identity
for a fixed scope, or the full storage root for LWS and subscription records.
If the Solid base is `https://pods.example/tenant/solid`, the first segment
already determines the pod for every resource under that base. Use
`https://pods.example/tenant/` for both operations with the default policy.
Missing or incompatible scopes return 400. Rewrap takes no parameters.

1. Back up both KEKs separately from the data. Set
   `SOLID_SERVER_CRYPT_LOCAL_KEK_FILE` to the new file and
   `SOLID_SERVER_CRYPT_LOCAL_PREVIOUS_KEK_FILE` to the old one, then restart.
   Newly generated DEKs use the active KEK immediately.
2. POST `/admin/crypt/rewrap`. Each index record commits separately, preserving
   its DEK id, context, current flag and seal reservation. On error or interruption,
   keep both KEKs configured and repeat. Already current wraps are authenticated
   and left unchanged. Work scales with the number of stored DEKs, including
   retired keys.
3. After 204, unset the previous file and restart. Retain the necessary KEKs
   for each backup, including both for a snapshot taken midway through rotation.

Re-encryption scans the index and reads each selected body through the
authenticated decoder, including retained versions and trash under the original
pod. It merges stored inserts in memory, seals to a fresh immutable key and
replaces only the still-matching snapshot. Validators and content type survive.
No plaintext staging file is created. When a concurrent write wins, the pass
reads the latest snapshot and retries up to `READ_RACE_RETRIES` times. It also
follows a body that a version, trash or restore operation moves to another record
during the pass. After a crash the index names either the old or the new object.
The reconciler can collect unpublished encrypted objects.

A pass that logs completion leaves none of the pod's plaintext bodies in the
blob store. It removes plaintext bodies that no record names, such as one left
by a server that stopped during a write. The keys of those bodies do not say which
pod wrote them, so a pass over one pod removes them for all pods. A plaintext body
that an active hold keeps makes the pass incomplete. An encrypted body under a hold
keeps its retired DEK until the hold is released.

Native startup on an exclusive index and each re-encryption pass resume pending
reclaims, including stored inserts, even with history disabled. A retry verifies
current envelopes with no inserts and skips rewriting them. A read or seal failure
leaves the original pointer intact. Cleanup can fail after the new pointer commits.
Check the logs for incomplete migration and repeat the pass after resolving
storage errors or pausing concurrent writes. Also repeat after reinstating or
restoring an older snapshot.

Rust adapters forward `Store::crypt_admin` and `BlobStore::key_admin`.
`CryptAdmin` provides `accepts_pod`, `rotate_dek`, `rewrap` and `reencrypt` over the
shared store. `KeyAdmin` manages keys and provides `read_for_reseal`.
An outer `CountingBlobStore` counts each such read as a blob get, including
verification of an already current envelope.
The exclusive index implements `SparqClient::blob_records` and the atomic
snapshot replacement in `fold_appends`. The HTTP job guard is per lifecycle.
`Lifecycle::wait_for_crypt` waits for the background job. After draining requests,
`Lifecycle::stop_crypt` ends it at the next snapshot, and a later pass does the rest.

## Protection boundary

Keep the KEK available with the index and blobs. Losing it makes encrypted data
unrecoverable. Encrypted bodies are protected on lost or stolen volumes and
snapshots and from storage admins and cloud or backup operators with byte-plane
access and no key grant. P1 does not protect against root reading process memory
or the running host's mmap'd index. The sparq index directory stores the RDF graph
in plaintext on disk and requires a CMK-encrypted block volume (EBS, Azure Disk
or dm-crypt). Application-level index encryption is research (#2567). Equal
plaintext bodies with the same media type can share ETags across pods.
Stored inserts use opaque validators.

The `SQLB` prefix is reserved even in truncated or unsupported envelopes. Matching
bytes always take the envelope path, and authentication/framing errors propagate;
there is no plaintext retry. An unknown DEK id returns `UnknownDataKey` and emits
a warning containing only the blob key. The configured encrypted native runtime
installs warning logging when no subscriber is already installed; library callers
can supply their own subscriber.
A legacy plaintext body that begins with `SQLB`
therefore fails closed and contributes to the migration failure count. A truncated or
unsupported header is a framing error; a valid header naming an absent key returns
`UnknownDataKey`.
