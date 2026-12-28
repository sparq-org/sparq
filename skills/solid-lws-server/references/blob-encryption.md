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
| `SOLID_SERVER_CRYPT_PROVIDER` | `none` | `none` preserves plaintext writes; `local`, `aws-kms` and `azure-kv` enable envelopes, each needing its own build feature (`crypt`, `crypt-aws-kms`, `crypt-azure-kv`). A provider the binary lacks refuses startup as “not built”. |
| `SOLID_SERVER_CRYPT_LOCAL_KEK_FILE` | unset | Required by `local`: exactly 32 raw bytes in a regular file with no group/other permissions, such as `0600`. |
| `SOLID_SERVER_CRYPT_DEK_TTL_SECS` | `600` | Non-negative integer seconds (`0` expires immediately) for all unwrapped keys, including the current write key; expiry unwraps the existing key and skips its unused reservation. |
| `SOLID_SERVER_CRYPT_POD_SCOPE` | unset | Non-empty fixed Solid pod identity; otherwise Solid uses the first path segment. LWS uses the storage root. |
| `SOLID_SERVER_CRYPT_AWS_KMS_KEY_ID` | unset | Required by `aws-kms`: key ARN (recommended), key id or alias, recorded in every wrapped key. Pointing an alias at a new key makes existing data keys fail with `wrong KEK`. |
| `SOLID_SERVER_CRYPT_AWS_KMS_REGION` | from the key ARN | Signing region; required when the key id is not an ARN. |
| `SOLID_SERVER_CRYPT_AWS_KMS_ENDPOINT` | regional KMS endpoint | `https://<host>[:port]` override for a VPC interface endpoint, a partition outside `amazonaws.com`, or a local test endpoint (`http` only for loopback). Anything else aborts startup. |
| `SOLID_SERVER_CRYPT_AZURE_KEY_URL` | unset | Required by `azure-kv`: `https://<vault-host>/keys/<name>`, optionally versioned. Public Azure cloud only. |
| `SOLID_SERVER_CRYPT_AZURE_WRAP_ALG` | `RSA-OAEP-256` | `RSA-OAEP-256` or `A256KW`; any other value aborts startup. Only `A256KW` authenticates wrapped keys, as described below. |

Each provider reads only its own key settings; the TTL and scope settings apply to all
three. A missing or invalid KEK file, an absent cloud key reference, or a key id whose
region cannot be resolved aborts startup. The `aws-kms` provider binds `{pod, scheme}` as
the KMS encryption context; the `azure-kv` provider, whose wrap operations take no
additional authenticated data, seals a domain-separated commitment to the same canonical
context inside the wrapped block and compares it in constant time after unwrapping. Both
record the configured key reference and refuse a wrapped-key record naming another key
before any service call; `azure-kv` accepts exactly one alphanumeric version segment
after the configured key. Neither enters the wasm graph or the default build.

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
error code. Boot checks every record's provider and local KEK identity,
then unwraps one existing DEK plus every current DEK,
without repeating the probe if it is current. Pod pointers are built from records
without unwrapping other keys; those keys unwrap on first read through the shared
TTL cache and single-flight. A different local KEK returns `WrongKek` (reported as
`wrong KEK`), including when only retired records remain. Back up the KEK before
enabling encryption.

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

Back up the KEK independently and keep it available with the index and blobs.
Losing it makes the encrypted data unrecoverable. The index stays plaintext on
disk and requires a CMK-encrypted block volume (EBS, Azure Disk, or dm-crypt).
The protection does not cover a root admin reading process memory or the running
host's mmap'd index. See the server skill for the complete P1 threat model.

The `SQLB` prefix is reserved even in truncated or unsupported envelopes. Matching
bytes always take the envelope path, and authentication/framing errors propagate;
there is no plaintext retry. An unknown DEK id returns `UnknownDataKey` and emits
a warning containing only the blob key. The configured encrypted native runtime
installs warning logging when no subscriber is already installed; library callers
can supply their own subscriber.
A legacy plaintext body that begins with `SQLB`
therefore fails closed; P1-4 re-encryption will report those blobs. A truncated or
unsupported header is a framing error; a valid header naming an absent key returns
`UnknownDataKey`.
