# sparq-lws-crypt

Native, unpublished workspace crate for key providers, the `e1` encrypted blob format and `s1` sealed streams
([#7189](https://github.com/sparq-org/sparq/issues/7189)), consumed by the default-off native
`sparq-lws-core/crypt` decorator and its server environment configuration. Its API and dependencies
are absent on wasm32. The default build runs on the existing `aws-lc-rs`, `zeroize` and
`async-trait`; the cloud providers below add HTTP/JSON edges already in the workspace tree, and no vendor cloud SDK.

## 🚀 Quickstart

Use a path dependency from a native consumer. Load a raw, exactly 32-byte KEK with
`LocalKeyProvider::from_file(path)`; on Unix the opened regular file must have no group/other
permissions (for example `0600`). File errors omit the path.

```rust,ignore
use sparq_lws_crypt::{Dek, KeyContext, KeyProvider, LocalKeyProvider, open, seal};

# async fn example() -> sparq_lws_crypt::Result<()> {
let provider = LocalKeyProvider::from_file("/run/secrets/blob-kek")?;
let context = KeyContext { pod: "https://pods.example/alice/".into(), scheme: "b1".into() };
let (secret, wrapped) = provider.generate_data_key(&context).await?;
let stored_key = wrapped.to_bytes()?;
// The caller allocates a unique random id per DEK and persists it with the wrapped key.
let dek = Dek::new(secret, [0x71; 16], 0)?; // illustrative id only
let envelope = seal(&dek, "b1/blob-key", b"body")?;
assert_eq!(open(&dek, "b1/blob-key", &envelope)?, b"body");
# Ok(())
# }
```

`seal` returns `Result<Vec<u8>>`: randomness, length limits and exhausted budgets can fail.
`SecretKey` owns zeroizing storage, has no `Clone`, and exposes bytes only via explicit provider
borrows. Key diagnostics are redacted; returned plaintext buffers belong to the caller.

## ✨ Features

### e1 byte format

All offsets and lengths below count bytes. AES-256-GCM uses a 16-byte tag.

| Offset | Length | Field |
| --- | --- | --- |
| 0 | 4 | ASCII `SQLB` |
| 4 | 1 | version `01` |
| 5 | 16 | `dek_id` |
| 21 | 12 | fresh random nonce |
| 33 | plaintext length | ciphertext |
| end minus 16 | 16 | authentication tag |

AAD is exactly `"e1" || dek_id || u32BE(blob_key byte length) || blob_key UTF-8`, with no URI or Unicode normalization. Each DEK belongs to exactly one pod and unwraps only under that pod's `KeyContext`, so its unique `dek_id` in AAD binds the envelope to that pod's key identity as well as the blob key. The caller must never reuse DEK material across pods.

`parse_header` reads a complete header without authenticating it; `open` also requires a tag, checks the expected id and authenticates first. `is_envelope` reserves every `SQLB` prefix, even truncated or unknown versions: a matching blob must go through `open`, with errors propagated; other prefixes can remain legacy plaintext `b1` blobs. A new version bumps the version byte after the reserved `SQLB`, and old readers refuse unknown versions.

### s1 sealed streams

`StreamSealer` and `StreamOpener` seal and open bytes of any length piece by piece, such as a copy of the index. A stream is `SQLS || 01 || LP(WrappedKey) || chunk …`, and its data key is used for nothing else. Each chunk is AES-256-GCM ciphertext and tag of 65,536 plain bytes; the last one holds the rest, and only an empty stream has an empty chunk.
The nonce is `000000 || last || u64BE(position)`, where `last` is `01` for the last chunk and `00` before it. AAD is `"s1" || KeyContext bytes || nonce`, so a chunk that is changed, missing, moved, or from a stream with another name does not open.
Use nothing before `finish` succeeds: only then is the stream known to be complete. Both sides return the SHA-256 digest of the sealed stream. The format shows that a holder of the key service's permission to wrap made the stream, not that it is the newest one.

### Context and wrapped-key formats

`KeyContext::to_bytes()` has exactly one canonical encoding:
`SQLC || 01 || u32BE(pod length) || pod || u32BE(scheme length) || scheme`. Both strings are exact
UTF-8. It is the local wrapping AAD and the canonical context every provider binds to; length
prefixes prevent field ambiguity.

`WrappedKey::to_bytes()` is `SQLK || 01 || LP(provider_id) || LP(kek_id) || LP(payload)`, where
`LP` is `u32BE(byte length) || bytes`. Identifiers are UTF-8 and the payload is opaque; parsing
rejects invalid UTF-8, truncated/oversized fields, unknown versions and trailing bytes. Local
`provider_id` is `local`, its payload is `nonce(12) || encrypted DEK(32) || tag(16)` under
AES-256-GCM with a fresh random nonce and canonical context AAD, and its `kek_id` is lowercase hex of the first 16 bytes of `SHA-256("sparq-lws-crypt/local-kek-id/v1\0" || KEK)` (`\0` is one zero byte). Every provider rejects a wrapped key naming a KEK it is not configured with before attempting an unwrap; a matching id with an invalid tag or context returns `AuthenticationFailed`.
`LocalKeyProvider::with_previous_file(path)` adds an unwrap-only KEK with the same file checks. `KeyProvider::check_kek` compares a record's KEK id with the configured ones without unwrapping. `rewrap` authenticates the context and wraps the same DEK with the active KEK, leaving active wraps unchanged. The cloud providers take the key being replaced as `previous_key_id` / `previous_key_url` / `previous_key_name`.

### Cloud key providers (default-off)

`--features aws-kms` adds `AwsKmsKeyProvider`: KMS `GenerateDataKey`/`Decrypt` under an `EncryptionContext` of `{pod, scheme}`, signed with SigV4 from the workload identity's credentials. KMS rotation keeps the key id, so `rewrap` only checks such records; one under the previous key moves through `ReEncrypt`, which needs its own grants.
`--features azure-kv` adds `AzureKeyVaultKeyProvider`: Key Vault / Managed HSM `wrapKey`/`unwrapKey` over a managed identity. Those operations take no additional authenticated data, so the provider wraps an unkeyed commitment to the `KeyContext` with the data key and compares it after unwrapping. A wrapped key it issued fails closed under any other pod or scheme, but only `A256KW` also shows who made one (see the threat model). `rewrap` unwraps and wraps again, so a record moves to the current key version or, from the previous key, to another key or vault.
`--features gcp-kms` adds `GcpKmsKeyProvider`: Google Cloud KMS `encrypt`/`decrypt` with the canonical `KeyContext` as additional authenticated data, for the service account of the machine. Cloud KMS has no data-key call, so this process makes the key. `rewrap` unwraps and wraps again, so a record moves to the primary key version or, from the previous key, to another key. The server has no setting for it yet.
`--features attested` adds `AttestedKeyProvider`, for a KEK that a key service releases only against platform evidence and for a limited time. A backend implements `AttestedRelease`. With `gcp-kms` there is one for Google's Confidential Space, `ConfidentialSpaceRelease`: it exchanges the launcher's token for a short-lived credential and tries that out on the key, so an image whose digest the key's policy does not name gets `ReleaseDenied`. It is tested against a stand-in for Google's services only, and the server has no setting for it ([design](../../research/lws-confidential-computing.md)). Without a first grant there is no provider, and a background task renews the grant before it ends. If that keeps failing, the grant is dropped at its end and every call fails with `AttestationUnavailable` or `ReleaseDenied`. Removing a measurement from the key policy does not reach a grant or data key that a process already holds.

Each provider's `kek_id`, payload framing and refusal rules are on its type. Requests go through the `HttpTransport` seam; the default client follows no redirects and caps response bodies. A refused request logs its status and the service's error code through `tracing`, never its message, URL, credentials or key. Throttling, request timeouts, server errors and lost connections are tried again a few times after short jittered waits. The whole operation ends within twice the per-request `timeout`, and any other answer is final. These calls need a Tokio runtime with its timer enabled.

**What is erased on drop:** `SecretKey`, the buffers these providers allocate for a data key (bodies, decoded blocks, parsed JSON strings), and their copies of the AWS secret access key.
**What is not:** the HTTP and TLS client's own buffers, which hold the Azure `wrapKey` and Google `encrypt` requests and every response in plaintext; base64 and JSON scratch space; bearer and session tokens and the headers carrying them; memory the operating system has swapped or dumped.

### Key lifecycle

The hard limit is **2^32 seal attempts per DEK**, using random 96-bit nonces; rotate early.
`Dek::seal_count()` includes failed attempts after reservation, and its atomic counter cannot wrap past the limit across callers sharing a `Dek`. Import a conservative lifetime count with `Dek::new`;
persist reservations before use or rotate on restart. Independently imported copies have separate counters, exhausted keys stay readable, and a heavily used KEK must be rotated too.

### Server integration and KEK rotation

The native `sparq-lws-core/crypt` decorator stores wrapped DEKs in reserved index records
outside HTTP and blob GC: `WrappedKey::to_bytes()`, random `dek_id`, pod, scheme (`lws`/`solid`),
creation time, current flag and `reserved_seals`. It durably reserves `2^16` attempts before use;
restart/expiry skips unused attempts, rotation starts a fresh key at `2^31`, and per-pod reservations
and per-id unwraps share one TTL policy. Boot checks which KEK every record names and unwraps the newest (`local`: also every current key; a cloud provider with no key records yet must first wrap and unwrap a throwaway key), then upgrades blobs to major 2, which provider `none` cannot reopen. Back up index, blobs and key material together. For a KEK change, set the provider's previous-key setting (`SOLID_SERVER_CRYPT_LOCAL_PREVIOUS_KEK_FILE` for `local`, default unset) until the [rewrap](../../skills/solid-lws-server/references/blob-encryption.md#rotation-and-recovery) succeeds.

### Threat model

This layer protects blob bytes on lost/stolen volumes and snapshots, from cloud/backup operators
with byte-plane access and no KMS grant, and from storage admins without the KEK. It does **not**
protect against a root admin dumping process memory or reading the mmap'd index on the running host
(P3 scope). Someone who can **write** the index can replace a wrapped-key record. `local`, `aws-kms`, `gcp-kms` and `A256KW`
refuse one made without the KEK or KMS access. `RSA-OAEP-256`, the `azure-kv` default, gives confidentiality and binding of genuine records
but **not** authenticity: an index writer who also holds the RSA public key can choose the key that protects a pod's new bodies. **The sparq index directory holds the RDF graph in plaintext on
disk; P1 requires it to sit on a CMK-encrypted block volume (EBS/Azure Disk/dm-crypt).** Application-level index encryption
is research, see [`research/e2ee-queryable-options.md`](../../research/e2ee-queryable-options.md). Equal plaintext bodies and media types can yield equal ETags across pods. Stored inserts use opaque tags.

## 📚 Learn more

[Solid/LWS server skill](../../skills/solid-lws-server/SKILL.md): server integration status.
Run `cargo test -p sparq-lws-crypt` (add `--features aws-kms,azure-kv,gcp-kms,attested` for the provider contract
tests) for vectors, tampering, parser properties, nonce uniqueness and key-file permissions.
`tests/vectors/` holds public test-only keys and deterministic vectors from an independent AES-GCM implementation. The nonces of `e1` go through private hooks: the public API has no way to choose one.

## License

MIT OR Apache-2.0, like the workspace.
