# Native blob encryption integration

The published container image has every provider below. A native build needs
`cargo build -p sparq-lws-core --features crypt`. Set
`SOLID_SERVER_CRYPT_PROVIDER=local`. The native runtime wraps the selected blob
backend in one shared decorator per exclusive index. The default provider `none`
preserves plaintext writes and needs no encryption build feature. Both ephemeral
and data-directory backends support local encryption; only a data directory
preserves bytes and wrapped keys across restart. The wasm graph excludes `crypt`.
The envelope uses the `e1` format from
[sparq-lws-crypt](../../../crates/sparq-lws-crypt/README.md).

| Setting | Default | Effect |
| --- | --- | --- |
| `SOLID_SERVER_CRYPT_PROVIDER` | `none` | `none` preserves plaintext writes; `local`, `aws-kms` and `azure-kv` enable envelopes, each needing its own build feature (`crypt`, `crypt-aws-kms`, `crypt-azure-kv`). A provider the binary lacks refuses startup as “not built”. |
| `SOLID_SERVER_CRYPT_LOCAL_KEK_FILE` | unset | Required by `local`: exactly 32 raw bytes in a regular file with no group/other permissions, such as `0600`. |
| `SOLID_SERVER_CRYPT_LOCAL_PREVIOUS_KEK_FILE` | unset | Optional previous local KEK for unwrap during rotation, with the same file requirements. |
| `SOLID_SERVER_CRYPT_DEK_TTL_SECS` | `600` | Non-negative integer seconds (`0` expires immediately) for all unwrapped keys, including the current write key; expiry unwraps the existing key and skips its unused reservation. |
| `SOLID_SERVER_CRYPT_POD_SCOPE` | unset | Non-empty fixed Solid pod identity; otherwise Solid uses the first path segment. LWS uses the storage root. |
| `SOLID_SERVER_CRYPT_AWS_KMS_KEY_ID` | unset | Required by `aws-kms`: key ARN (recommended), key id or alias, recorded in every wrapped key. Pointing an alias at a new key makes existing data keys fail with `wrong KEK`. |
| `SOLID_SERVER_CRYPT_AWS_KMS_PREVIOUS_KEY_ID` | unset | Key being replaced, spelled as `SOLID_SERVER_CRYPT_AWS_KMS_KEY_ID` was, for unwrap and rewrap while moving to another key in the same region. An ARN naming another region aborts startup. |
| `SOLID_SERVER_CRYPT_AWS_KMS_REGION` | from the key ARN | Signing region; required when the key id is not an ARN. |
| `SOLID_SERVER_CRYPT_AWS_KMS_ENDPOINT` | regional KMS endpoint | `https://<host>[:port]` override for a VPC interface endpoint, a partition outside `amazonaws.com`, or a local test endpoint (`http` only for loopback). Anything else aborts startup. |
| `SOLID_SERVER_CRYPT_AZURE_KEY_URL` | unset | Required by `azure-kv`: `https://<vault-host>/keys/<name>`, optionally versioned. Public Azure cloud only. |
| `SOLID_SERVER_CRYPT_AZURE_PREVIOUS_KEY_URL` | unset | Key being replaced, in the same form, for unwrap and rewrap while moving to another key. It may be in another vault or Managed HSM. |
| `SOLID_SERVER_CRYPT_AZURE_WRAP_ALG` | `RSA-OAEP-256` | `RSA-OAEP-256` or `A256KW`; any other value aborts startup. Only `A256KW` authenticates wrapped keys, as described below. |

Each provider reads only its own key settings; the TTL and scope settings apply to all
three. A missing or invalid KEK file, an absent cloud key reference, or a key id whose
region cannot be resolved aborts startup. The `aws-kms` provider binds `{pod, scheme}` as
the KMS encryption context; the `azure-kv` provider, whose wrap operations take no
additional authenticated data, seals a domain-separated commitment to the same canonical
context inside the wrapped block and compares it in constant time after unwrapping. Both
record the configured key reference and refuse a wrapped-key record naming neither that
key nor the previous one before any service call; `azure-kv` accepts exactly one
alphanumeric version segment after the key. Neither enters the wasm graph or the default build.

The commitment is an unkeyed hash of public values. It stops a genuine wrapped key from
being used for another pod or scheme, but does not show who made one. `local`, `aws-kms`
and `A256KW` refuse a wrapped key made without the key-encryption key or KMS access.
`RSA-OAEP-256` is public-key encryption and does not: someone who can write the index and
holds the RSA public key can install a record holding a data key of their choice, retire
the real one, and later read that pod's new bodies from the byte plane. Existing bodies
stay readable, so nothing looks wrong. Use `A256KW` on Managed HSM, or restrict write
access to the index and `keys/read` on the vault.

A cloud provider with no key records yet must wrap and unwrap one throwaway key before
the index or the format marker is written. If the key, endpoint, credentials or grants
are wrong, startup is refused, names the settings to check, and leaves the directory
readable by provider `none`. A refused call also logs the HTTP status and the service's
error code.

Boot compares every record's provider and KEK identity with the configuration, without
unwrapping. A record outside the configured set of KEKs refuses startup with
`WrongKek` (reported as `wrong KEK`), including when only retired records remain. Boot
then unwraps the newest record, which proves that the key, the credentials and the
unwrap grant work. `local` also unwraps every pod's current DEK. A cloud provider does not:
that would take a service call for each pod before the server is ready. The other keys
unwrap on first use through the shared TTL cache and single-flight, so a cloud record that
is damaged, or whose key version is disabled, shows as an error for that pod alone. While
moving to another key, the first new data key or the rewrap proves the grants on the new one.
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
A failed call releases the key and pod slots it leaves empty. Unscoped `get` opens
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

[Online snapshots](native-storage.md#online-snapshots) taken before encryption is
first enabled cannot be restored afterwards, because their saved marker no longer
matches. Restore is a rollback for a healthy index and does not repair a missing or
damaged one. Make an [offline backup](native-storage.md#make-an-offline-backup)
before the upgrade. Expire the older snapshots once you no longer need them. Only the
periodic orphan sweep, enabled with `SOLID_SERVER_RECONCILE_INTERVAL_SECS`, or a
[re-encryption pass](#rotation-and-recovery) frees the plaintext bytes they kept.

## Rotation and recovery

The native `crypt` build reserves the following paths relative to the storage root.
All require authenticated storage-root Write in Solid or storage-root Modify in
LWS. Keep these permissions restricted to operators. Use the normal protocol
credentials. An admin response never includes resource bytes or index rows.
An authorized request without an encrypted store returns 404. Concurrent
maintenance requests return 409 while one job is in progress.

| POST path | Effect |
| --- | --- |
| `/admin/crypt/rotate-dek?pod=https%3A%2F%2Fpods.example%2Falice%2F` | A 204 means subsequent seals use a new DEK. Old bodies stay readable. Repeating rotation creates another key. |
| `/admin/crypt/rewrap` | A 204 means every current and retired DEK is wrapped under the active KEK. No resource blob is read or rewritten by the key operation. A 500 means it stopped at a record it could not move: the log names the cause, that record is unchanged, and a repeat continues. A shutdown also answers 500. If the request ends first, by the request timeout or a closed connection, the work goes on: see step 2 below. |
| `/admin/crypt/reencrypt?pod=https%3A%2F%2Fpods.example%2Falice%2F` | A 202 accepts a background pass. The server log says when it starts and whether it ended complete or incomplete. |

Supply exactly one `pod` field for the two per-pod operations. Use the first
segment URL including its trailing slash for Solid, the exact configured identity
for a fixed scope, or the full storage root for LWS and subscription records.
If the Solid base is `https://pods.example/tenant/solid`, the first segment
already determines the pod for every resource under that base. Use
`https://pods.example/tenant/` for both operations with the default policy.
Missing or incompatible scopes return 400. Rewrap takes no parameters.

A well-formed identity of a pod this storage does not know, such as a mistyped one,
returns 404 and changes nothing. The pod of the storage root itself is always known, and
that covers a fixed scope and LWS. Any other pod is known when it has one of: an index
entry for its container or for a resource of that name directly below the origin, a data
key, or a trashed resource or retained version. The check does not scan the live
resources. Every write over HTTP creates the pod's container. A Rust caller that writes
to the store without creating containers is known once it has written an encrypted body.

Whether a KEK change needs a rewrap depends on the provider:

| Change | What to do |
| --- | --- |
| `local`: a new KEK file | The procedure below. |
| `aws-kms`: automatic or on-demand rotation of the key | Nothing. The key and its earlier material stay, and KMS picks the right one. A rewrap only checks the records. |
| `azure-kv`: a new version of the key | POST the rewrap, with no setting changed. Each record moves to the version the vault uses now. Keep older versions enabled until it has succeeded, as in step 2 below. |
| `aws-kms`, `azure-kv`: another key | The procedure below. It needs extra grants: see `deploy/aws/README.md` and `deploy/azure/README.md`. |

1. Back up both local KEKs separately from the data. Set the provider's key setting to the
   new key and its previous-key setting to the old one, then restart: for `local`,
   `SOLID_SERVER_CRYPT_LOCAL_KEK_FILE` and `SOLID_SERVER_CRYPT_LOCAL_PREVIOUS_KEK_FILE`.
   Newly generated DEKs use the active KEK immediately.
2. POST `/admin/crypt/rewrap`. Each index record commits separately, preserving
   its DEK id, context, current flag and seal reservation. On error or interruption,
   keep both KEKs configured and repeat. Already current wraps are authenticated
   and left unchanged. A cloud provider replaces a record only after unwrapping its
   replacement. Work scales with the number of stored DEKs, including
   retired keys, with one or more service calls for each under a cloud provider. With
   many keys that can take longer than `SOLID_SERVER_REQUEST_TIMEOUT_SECS`, which answers
   504 but does not stop the work. The server log then has the result. After the `key
   rewrap started` line of your own request, `key rewrap complete` stands for the 204, and
   after `key rewrap incomplete`, or when the process stopped with neither line, repeat the
   request. An earlier line says nothing about this change. A 409 means that other key
   maintenance is running and yours has not started: repeat the request when it has ended.
3. Once the rewrap has succeeded, unset the previous key and restart. Retain the necessary KEKs
   for each backup and each retained [online snapshot](native-storage.md#online-snapshots).
   A rewrap changes only the live index. A snapshot taken before it keeps the old
   wraps, so restoring that snapshot needs the previous KEK, and one taken midway
   through rotation needs both. Set the previous key again before restoring, then
   repeat the rewrap.

A rewrap keeps the data keys themselves. After moving from `RSA-OAEP-256` to `A256KW`,
also rotate each pod's DEK, so that new bodies use a key made under the authenticated
wrapping. Changing the provider itself is not supported: a record naming another provider
refuses startup.

Re-encryption scans the index and reads each selected body through the
authenticated decoder, including retained versions and trash under the original
pod. It merges stored inserts in memory, seals to a fresh immutable key and
replaces only the still-matching snapshot. Validators and content type survive.
No plaintext staging file is created. When a concurrent write wins, the pass
reads the latest snapshot and retries up to `READ_RACE_RETRIES` times. It also
follows a body that a version, trash or restore operation moves to another record
during the pass. After a crash the index names either the old or the new object.
The reconciler can collect unpublished encrypted objects.

The server writes a line to standard error when a pass starts and another when it
ends, each naming the pod: `blob re-encryption started`, then `blob re-encryption
complete` or `blob re-encryption incomplete` with the reason. A start without an end
means that the process stopped during the pass. Repeat an incomplete pass once
its cause is gone.

A pass that logs completion leaves none of the pod's plaintext bodies in the
blob store. It removes plaintext bodies that no record names, such as one left
by a server that stopped during a write. The keys of those bodies do not say which
pod wrote them, so a pass over one pod removes them for all pods. A plaintext body
that an active hold keeps makes the pass incomplete. An encrypted body under a hold
keeps its retired DEK until the hold is released.
This removal applies to the whole blob namespace, so the store needs a bucket prefix
or directory that no other store uses.

A retained online snapshot pins its bodies, including plaintext ones. The log counts
bodies kept only by snapshots apart from those that were not re-encrypted. Their pod
is not known, so they make a pass over any pod incomplete. To finish the migration:

1. Move the snapshots taken before encryption out of `snapshots/`. They cannot be
   restored any more.
2. Restart the server, which loads the remaining pins.
3. POST the re-encryption for each pod and wait for its `complete` line.

Native startup on an exclusive index and each re-encryption pass resume pending
reclaims, including stored inserts, even with history disabled. Solid startup spends
at most ten seconds on them before it serves. The rest waits for the next start,
history sweep or pass. A retry verifies
current envelopes with no inserts and skips rewriting them. A read or seal failure
leaves the original pointer intact. Cleanup can fail after the new pointer commits.
Check the logs for incomplete migration and repeat the pass after resolving
storage errors or pausing concurrent writes. Also repeat after reinstating or
restoring an older snapshot.

Rust adapters forward `Store::crypt_admin` and `BlobStore::key_admin`.
`CryptAdmin` provides `accepts_pod`, `has_pod`, `rotate_dek`, `rewrap` and `reencrypt` over
the shared store. `has_pod` is the 404 rule above; `rotate_dek` itself creates a key for any pod. `KeyAdmin` manages
keys and provides `has_dek` and `read_for_reseal`.
An outer `CountingBlobStore` counts each such read as a blob get, including
verification of an already current envelope.
The exclusive index implements `SparqClient::blob_records` and the atomic
snapshot replacement in `fold_appends`. The HTTP job guard is per lifecycle.
`Lifecycle::wait_for_crypt` waits for the background job. Once
[`Drain::draining`](native-storage.md#drain-and-handover) resolves, call
`Lifecycle::stop_crypt`. It ends the job before its next body, blob cleanup or key, and a
later one does the rest. Await it again at the start of the `compact` future, because
`Drain::run` does not wait for the job.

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
a warning containing only the blob key. When no subscriber is already installed, the
configured encrypted native runtime installs one that writes warnings and the
re-encryption lines above to standard error. Library callers can supply their own
subscriber and need the INFO level of `sparq_lws_core::crypt_http` for those lines.
A legacy plaintext body that begins with `SQLB`
therefore fails closed and contributes to the migration failure count. A truncated or
unsupported header is a framing error; a valid header naming an absent key returns
`UnknownDataKey`.
