# Running the LWS server under attested confidential computing

> **Status: provisional design record** for [#7191](https://github.com/sparq-org/sparq/issues/7191)
> (parent [#7187](https://github.com/sparq-org/sparq/issues/7187)). In `sparq-lws-crypt` the
> `attested` module (§4, task 4) and the backend for Confidential Space (task 5) are implemented. The
> backend has only been tested offline against stub endpoints, and `sparq-lws-core` has no setting
> for either. The evaluation recipe in
> [`deploy/gcp/confidential-space/`](../deploy/gcp/confidential-space/README.md) has **not been run
> on a cloud**; its shim has only been tested offline against stub endpoints. No external review of
> this design has taken place.
>
> **Scope.** Which platform fits the server, how attestation reaches the key provider, what happens
> to the index on disk, and what trust remains. It makes no claim that any administrator is unable
> to read data; each statement below names the platform and policy it depends on.

## 1. Summary of decisions

| # | Decision | Why |
| --- | --- | --- |
| D1 | Treat the **tenant administrator** and the **cloud operator** as two adversaries. | No platform surveyed addresses both by default for our server shape (§3). |
| D2 | Durable target: **AWS attestable instance (NitroTPM)** against the tenant administrator. | The only surveyed path with a documented workload measurement, an ordinary block volume and a key response encrypted to the attested instance. |
| D3 | First runnable recipe: **GCP Confidential Space**, not the Azure VM the issue suggested. | Digest-gated Cloud KMS release is documented end to end, and `proof-methods/tee` already launches and verifies that platform. |
| D4 | Keep the `KeyProvider` signatures. `AttestedKeyProvider` wraps a **release backend**, not an arbitrary provider. | The trait has no evidence argument, and each cloud takes evidence in a different place (§4). |
| D5 | Hold one short-lived **grant** in memory, renew early, fail closed at expiry. | Matches the existing DEK cache, which never serves an expired key. |
| D6 | Index: a **persistent sealed volume** where the platform measures the workload and offers a disk; an ephemeral volume plus sealed off-host snapshots elsewhere. | A restart should not normally lose acknowledged writes. |
| D7 | Upgrades allow **exact measurements**, old and new side by side, for a bounded window. A measurement withdrawn for a defect takes its keys with it. | Signer-based rules admit every past image the signer approved. Removing a policy entry does not recall what an image already saw. |
| D8 | Reuse the verifiers in `proof-methods/tee` by extracting a leaf crate. | They already check Nitro documents and Confidential Space tokens; the server must not depend on the proof workspace. |
| D9 | The KEK, its wrapped copies and the policy that guards them live in an **account or project the VM's administrators do not control**. | An owner of the key's project can use the key without attestation (§6). |
| D10 | Restores and boots check an **external generation record** and refuse when freshness is unknown. | Sealing proves who wrote a snapshot, not that it is the latest one (§5). |

## 2. How the evidence was gathered

All sources were accessed on 2026-12-24. The session could not open `docs.aws.amazon.com`,
`learn.microsoft.com` or `docs.cloud.google.com` directly, so each platform fact carries a label:

- **[R]** read in full in a vendor-published source: an API model, source code, or the Markdown
  behind a documentation page.
- **[S]** seen only as a search summary of the vendor page. Check the linked page before relying on
  the exact wording or value.
- **[U]** not confirmed. Section 10 lists these in one place.

In-repository facts were read at `fb56ebcab`, which includes online snapshots (#7557). The KMS providers
(#7559) have merged since. Three inputs are open pull requests and may change: key rotation (#7556), the
Azure VBS enclave (#7560) and drain/handover (#7548).

## 3. Platform fit

### What the server needs

- One long-lived process holding an exclusive lock on `<data>/index`, which is plaintext RDF read
  through `mmap`. Blobs can be `e1` envelopes when `crypt` is enabled.
- A block-backed local filesystem with working `fsync`.
- Outbound HTTPS for key release, identity-provider discovery and, optionally, object storage.
- Inbound HTTPS that ends inside the protected environment.
- A measurement covering the server binary **and** its configuration. A changed trusted issuer or
  admin setting can expose data through the normal API, without touching the binary.

### Two adversaries

- **Tenant administrator:** has root-level access in the customer's cloud account, and today can
  read process memory or the mapped index. This is the gap #7191 names.
- **Cloud operator:** works for the provider and has access to hosts or the hypervisor.

Memory encryption mainly addresses the second. The first needs an image without a login path, plus
a key policy tied to that image. A VM that is encrypted but lets an administrator log in as root
leaves the issue's gap open.

### Comparison

| Platform | Tenant administrator | Cloud operator | Disk and network fit | Key release |
| --- | --- | --- | --- | --- |
| AWS Nitro Enclaves | Measured image, no login | Trusts the Nitro system | Poor: vsock through the parent; no documented block volume found | Native KMS conditions |
| **AWS attestable instance (NitroTPM)** | Measured boot image, if built without a login path | Trusts the Nitro system | Good: ordinary instance and EBS | Native KMS conditions |
| AWS SEV-SNP instance | Needs measured boot as well | CPU-signed report | Good | No KMS condition found for the SNP report |
| Azure Confidential VM | **Not addressed** by the usual claims | SEV-SNP or TDX | Good: managed disks | Secure Key Release |
| Azure confidential containers (ACI) | Container policy hash claim | SEV-SNP | Unclear for a writable index | Secure Key Release sidecar |
| **GCP Confidential Space** | Measured container digest, no login on production images | SEV or TDX | Partial: no persistent disk | Workload identity to Cloud KMS |
| GCP Confidential VM (plain) | No documented workload-gated path found | SEV, SEV-SNP or TDX | Good | Unconfirmed |

"Addressed" means the platform documents a mechanism. It still depends on the policy and image, and
on the residual trust in §6.

### AWS

- KMS accepts an attestation document as `Recipient` on `Decrypt`, `GenerateDataKey`,
  `GenerateDataKeyPair`, `DeriveSharedSecret` and `GenerateRandom`, for Nitro Enclaves and NitroTPM.
  The only listed key-encryption algorithm is `RSAES_OAEP_SHA_256`. The response carries
  `CiphertextForRecipient` and a null `Plaintext`. **[R]** [KMS API model][aws-kms-model]
- `Encrypt`, `ReEncrypt` and `CreateGrant` take no `Recipient`, so no caller can be attested for them.
  Grants count alongside key and IAM policies, and a multi-Region replica has a key policy of its own.
  **[R]** [KMS API model][aws-kms-model] The key policy has to close these paths; see
  [the AWS key policy](#the-aws-key-policy).
- Enclave conditions are `kms:RecipientAttestation:PCR<ID>` **[S]** [conditions][aws-enclave-cond];
  NitroTPM conditions are `kms:RecipientAttestation:NitroTPMPCR4`, `…PCR7` and `…PCR12` **[S]**
  [conditions][aws-tpm-cond]. CloudTrail records the module id and PCRs **[S]**
  [CloudTrail][aws-ct-tpm].
- PCR4 covers the boot binary, including a unified kernel image; PCR7 the Secure Boot policy; PCR12
  the kernel command line. AWS publishes tools that attest and precompute these values. **[R]**
  [NitroTPM tools][aws-tpm-tools]
- An attestable AMI is documented for this use **[S]** [attestable AMIs][aws-attestable]. An AWS
  article describes the shape we need: a verity-protected read-only root whose hash feeds PCR4, KMS
  release of a disk key into tmpfs, and a LUKS-encrypted EBS data volume **[S]**
  [zero-operator database][aws-zero-op].
- Nitro Enclaves reach the network only through a vsock channel to the parent, and enclave memory
  is fixed for its lifetime **[S]** [concepts][aws-enclave-concepts]. That would mean a proxy for
  all traffic and a remote block layer for the index, so enclaves are rejected for this server.
- SEV-SNP is offered on some AMD families and must be selected at launch **[S]**
  [requirements][aws-snp]. The KMS API model names only Nitro Enclaves and NitroTPM **[R]**, so a
  separate verifier would be needed to gate a key on the SNP report.

NitroTPM attestation is signed by AWS infrastructure. It is **not** CPU-vendor evidence and does not
remove trust in AWS.

### Azure

- Secure Key Release exports a key when a Microsoft Azure Attestation (MAA) token satisfies the
  key's release policy, on Key Vault Premium or Managed HSM. Policies combine authorities under
  `anyOf` with claim lists. **[R]** [concept][az-skr]
- The usual VM claims are attestation type `sevsnpvm` and compliance `azure-compliant-cvm` **[R]**
  [policy examples][az-policy]. They identify a compliant VM, not the software running in it. A
  tenant administrator with root on such a VM meets the same policy. The two pages place these
  claims at different paths, so read them from a live token first.
- MAA defines `x-ms-azurevm-attested-pcr-values` for Trusted Launch **[R]** [concept][az-skr].
  Whether a Confidential VM token carries it next to the isolation claims is **[U]**. If it does, it
  could close the tenant-administrator gap with a measured image.
- `wrapKey` and `unwrapKey`, which #7559 uses, take no attestation. An attested Azure path must
  release the key and wrap locally, inside the VM.
- Confidential Containers on ACI expose the container-policy hash as `x-ms-sevsnpvm-hostdata`
  **[S]** [ACI key release][az-aci]. A writable, crash-safe block volume for the index is **[U]**.
  A secondary source reports that the AKS Confidential Containers preview was to be withdrawn during
  2026; its current status is **[U]**, so it is excluded.
- The VBS enclave in #7560 is a Windows user-mode enclave for a small proof workload and does not
  fit this Linux server.

### GCP

- Confidential Space puts the container digest, launch overrides and hardware model in a signed
  token. A workload identity provider can require a supported production image, and a Cloud KMS
  binding can name one digest. **[S]** [granting access][gcp-grant], [claims][gcp-claims]
- The binding adds a permission and removes none. An owner of the project that holds a key can also
  use the key **[S]** [separation of duties][gcp-sod], so the key and the identity pool need a project
  whose owners do not run the VM.
- The operator can override container environment and arguments only where image labels allow it.
  **[R]** [launch policy][gcp-launcher]
- The launcher accepts only `tmpfs` in `tee-mount`. The container's writable layer sits on a scratch
  partition the launcher expects to be encrypted with AES-GCM integrity. **[R]**
  [launcher][gcp-launcher] Google describes the key as per-boot, and the image as intended to run
  one workload without persistent storage. **[S]** [security overview][gcp-cs-sec],
  [images][gcp-images]
- Cloud KMS `Encrypt` and `Decrypt` accept additional authenticated data, but `Decrypt` returns
  plaintext over TLS with no recipient-encryption field. **[R]** [KMS discovery][gcp-kms] TLS to KMS
  must therefore end inside the VM.
- Plain Confidential VMs can obtain a Google attestation token, whose software name is `GCE` **[S]**
  [VM claims][gcp-vm-claims]. The vendor tool's help text says its audience option cannot be the STS
  audience **[R]** [`gotpm token`][gcp-launcher]. No documented Cloud KMS path gated on a workload
  measurement was found there **[U]**.
- Listed hardware models include SEV and Intel TDX, not SEV-SNP **[S]** [claims][gcp-claims]. The
  recipe defaults to TDX, because SEV without SNP lacks memory-integrity protection.

### Choice

**D2** picks the AWS attestable instance as the durable target because it alone combines a measured
image, a persistent disk and a recipient-encrypted key response in the documentation reviewed. Its
limit is explicit: the provider stays trusted. A deployment whose adversary includes the provider
needs a CPU-attested platform, today at the cost of either workload measurement (Azure) or a
persistent disk (Confidential Space).

**D3** picks Confidential Space for the first run. The repository already builds, launches and
verifies a workload there (`proof-methods/tee/gcp/`), and the gate can be tested without writing a
measured-boot image. The cost is that the run cannot demonstrate durable restart.

## 4. `AttestedKeyProvider`

### The existing contract

`KeyProvider` (`crates/sparq-lws-crypt/src/key.rs`) is an async, object-safe trait:

```rust
fn id(&self) -> &str;
async fn generate_data_key(&self, context: &KeyContext) -> Result<(SecretKey, WrappedKey)>;
async fn unwrap(&self, wrapped: &WrappedKey, context: &KeyContext) -> Result<SecretKey>;
fn check_kek(&self, wrapped: &WrappedKey) -> Result<()>;
async fn rewrap(&self, wrapped: &WrappedKey, context: &KeyContext) -> Result<WrappedKey>;
```

`rewrap` defaults to `ProviderUnavailable`. The issue asks for a wrapper that supplies the document on both calls.
A generic wrapper cannot do that, because evidence enters at a different point on each cloud:

| Cloud | Where evidence goes | What comes back |
| --- | --- | --- |
| AWS | `Recipient` on each KMS call | DEK encrypted to an attested RSA key |
| GCP | Token exchange, before KMS | Short-lived bearer credential for KMS |
| Azure | `release` on the key | The KEK itself, then used locally |

Adding an evidence argument to `KeyProvider` was rejected: `local` and plain KMS callers would carry
a parameter they ignore, and it would still not fit GCP or Azure.

### Types

These are in the default-off `attested` module of `sparq-lws-crypt`:

```rust
/// Produces platform evidence, optionally bound to a public key held in this process.
#[async_trait]
pub trait EvidenceSource: Send + Sync {
    async fn evidence(&self, request: &EvidenceRequest) -> Result<Evidence>;
}

pub struct EvidenceRequest {
    pub nonce: [u8; 32],
    pub public_key: Option<Vec<u8>>,
    pub audience: Option<String>,
}

/// Opaque bytes with a redacted `Debug`. A platform token can be a bearer credential.
pub struct Evidence(Zeroizing<Vec<u8>>);

/// Turns evidence into a provider that can use the KEK for a limited time.
#[async_trait]
pub trait AttestedRelease: Send + Sync {
    type Provider: KeyProvider;
    fn id(&self) -> &str;
    async fn establish(&self) -> Result<Grant<Self::Provider>>;
}

/// `lifetime` counts from the call to `establish`.
pub struct Grant<P> {
    pub provider: Arc<P>,
    pub lifetime: Duration,
}

/// One hour and 30 seconds by default.
pub struct AttestedOptions {
    pub max_lifetime: Duration,
    pub timeout: Duration,
}

pub struct AttestedKeyProvider<R: AttestedRelease> { /* id, current grant, renewal task */ }

impl<R: AttestedRelease + 'static> AttestedKeyProvider<R> {
    /// Fails unless a first grant is obtained, so a refused measurement stops startup.
    pub async fn connect(release: R) -> Result<Self>;
    pub async fn connect_with(release: R, options: AttestedOptions) -> Result<Self>;
}
```

`AttestedKeyProvider<R>` implements `KeyProvider`. Each backend owns an `EvidenceSource`; the wrapper
owns timing and failure rules only.

- **`id()` returns the inner provider's id.** `AttestedRelease::id` states it, and a grant whose
  provider has another id is refused. Startup rejects any DEK record whose `provider_id`
  differs (`crates/sparq-lws-core/src/store/blob_crypt.rs:349`), so a separate `attested` id would
  force a rewrap just to turn attestation on. Azure is the exception: locally wrapped keys have a
  different payload from `wrapKey`, so that backend needs its own id and a migration.
- **`rewrap` must be forwarded explicitly.** If the wrapper inherits the trait's default, rotation is
  refused on backends that support it. `check_kek` has no default.
- **The AWS backend refuses `rewrap`.** Wrapping an existing DEK needs `Encrypt` or `ReEncrypt`, which
  cannot be attested. KEK rotation there creates new DEKs instead, and the backend needs a
  [previous, unwrap-only key](#rotating-the-aws-key) to open the old ones meanwhile.
- **Async throughout.** The evidence helpers in `proof-methods/tee` are synchronous and take
  `&mut self`; adapters run them on a blocking thread.
- **Plain mode is not a fallback.** If attestation is configured and fails, the server must not
  retry with an unattested provider.

### Backends

- **AWS.** Generate an RSA key per grant, request a NitroTPM document bound to its public half, send
  it as `Recipient`, and decrypt the returned CMS structure in process. Extend the #7559 provider
  instead of copying it. That provider reads credentials only from the environment or a container
  endpoint, so instance-metadata credentials are a prerequisite. The attest tool reports a temporary
  failure when TPM storage is exhausted and tells callers to serialize and retry **[R]**, which is a
  second reason to cache one document per grant.
- **GCP** (built: `ConfidentialSpaceRelease`). Send the launcher's token to the STS endpoint, then call
  Cloud KMS with the federated credential. Cloud KMS has no data-key call in the API read, so generate
  the DEK in process and use `Encrypt` with `KeyContext::to_bytes()` as authenticated data. The exchange
  checks only the provider's condition. The digest is checked by the binding of the key, at each use.
  So every grant first wraps and unwraps a throwaway DEK. Otherwise a wrong image would start, and fail
  at its first request. The token comes from the launcher's file, not from its socket: the file has the
  audience of the token exchange, and nobody on this path would compare a nonce.
- **Azure.** Send an MAA token to `release`, keep the released KEK in a `SecretKey`, and wrap DEKs
  locally with the existing AES-GCM format under a new provider id.

### The AWS key policy

Conditioning `Decrypt` on a measurement is not enough, because permissions add up: any other statement,
IAM policy or grant that allows an operation without attestation is a second way to the key. The
policy is therefore specified by what **nobody** may do. On the KEK, no principal, including
administrators and the server's own role, may hold:

- `Decrypt`, or any `GenerateDataKey` variant, without the NitroTPM conditions of an allowed version;
- `Encrypt`, `ReEncryptFrom` or `ReEncryptTo` at all. `ReEncrypt` could move a wrapped key under a KEK
  with a weaker policy, and `Encrypt` could plant a wrapped key that its author knows. An unattested
  `GenerateDataKey` could plant one too;
- `CreateGrant` or `ReplicateKey` at all. Use a single-Region key.

Rules for writing it:

- Express these as explicit `Deny` statements, so that a later `Allow` cannot reopen them. Use one
  `Deny` per PCR: conditions for two PCRs inside one statement are ANDed, so the statement would deny
  only when both are wrong. The per-version `Allow` statements then tie each PCR4 to its PCR12.
- Each `Deny` must also match when the attestation key is **missing** from the request, which is the
  case for every unattested call. A plain negated operator (`StringNotEquals`) is expected to match then.
  Adding a `Null` condition that requires the key to be present would let unattested calls past the `Deny`,
  and an `…IfExists` operator in an `Allow` would admit them. Task 10 tests this case by itself.
- Leave out the usual statement that delegates the key to the account's IAM policies, or an account
  administrator can grant the missing permissions there.
- `PutKeyPolicy` undoes all of this. Name the few principals that hold it, keep them out of the VM's
  account, require two people, and alert on every use. The same people are trusted with the data.

Every rule above needs a refusal test before the design is relied on (§9, task 10).

#### Rotating the AWS key

KMS's own rotation changes the key material behind the same key and leaves old ciphertext readable, so it
is not a response to a leak. Retiring a KEK means a new KMS key and new DEKs. Resealing must still open the
old DEKs, and boot validates every stored record, while the provider in #7559 holds one key and answers
`WrongKek` for records that name another. The AWS backend therefore takes an optional **previous key**
that it uses only to unwrap, as the `local` provider does in #7556:

- Records that name either key are accepted, by the server and by the volume unlock step. Any other key
  is still `WrongKek`. New DEKs come only from the current key.
- For the window, both keys carry the policy above. On the previous key, only the measurement that does
  the resealing may call `Decrypt`, attested. Nothing may call `GenerateDataKey` there any more.

The procedure is:

1. create the new key, start the server with both, then restrict the previous key as above. Where key
   names are part of the measured configuration, this is an upgrade to a new measurement;
2. rotate every DEK through attested `GenerateDataKey` on the new key and reseal the blobs. Replace the
   volume key and the generation record's key, and take new snapshots, as in §5;
3. remove retired wrapped records, and check that no record on the volume, in the object store or in a
   retained snapshot names the previous key;
4. start the server without the previous key, then disable that key in KMS. A server that still finds an
   old record refuses to start, which shows the miss while the key can still be enabled again.

### Errors

`sparq_lws_crypt::Error` has two variants for this, both without payloads:

| Variant | Meaning | Handling |
| --- | --- | --- |
| `AttestationUnavailable` | The platform or attestation service produced no evidence, or none in time. | Retry with backoff. |
| `ReleaseDenied` | The authority refused the request. | Alert an operator; retry slowly. |

A denial must not become `AuthenticationFailed`, which callers read as tampering. Cloud responses
often do not say whether identity or measurement caused a refusal, so the message must not claim to
know. `blob_crypt.rs` flattens both into a backend error for HTTP callers.

### Caching and renewal

- Evidence and grants live only in process memory. They are never written to disk or logged.
- The lifetime is the shortest of the credential lifetime, the evidence lifetime and a configured
  maximum.
- Renewal starts at roughly four fifths of the lifetime with jitter, as Google's launcher does
  **[R]**. A background task does it, not the callers. So there is one renewal at a time, no call waits
  for it, and an idle server keeps a current grant.
- If renewal fails, the current grant stays usable until it expires. Then its provider is dropped, which
  erases a KEK it holds, and every call fails closed. The task waits longer after each failure, up to
  a minute, so a request burst does not become a KMS burst.
- The DEK cache is separate and unchanged. It drops an expired key before asking for a new one, so
  losing the KMS stops reads once the DEK TTL passes.

### Revocation

Removing a measurement stops new grants. It does not reach into a running process. The bound for
an unmodified server is the sum of:

1. policy propagation, which AWS and Google describe as eventually consistent;
2. the remaining grant lifetime, during which a DEK can still be unwrapped;
3. the DEK TTL (`SOLID_SERVER_CRYPT_DEK_TTL_SECS`).

Google documents that federated tokens cannot be revoked individually, and that removing the IAM
binding or adding a deny policy blocks their use **[S]** [compromised credentials][gcp-compromised].
For Azure, a released KEK stays valid until the KEK itself is rotated, so item 2 is only enforced by
our own code. To cut access faster, remove the policy entry **and** stop the VM. A sealed volume that
is already unlocked stays readable until the VM stops, whatever the DEK TTL.

### Clocks

The host can influence a guest's clock, so the server's clock must not decide whether evidence is
valid. The issuing service enforces expiry. Locally:

- measure lifetimes from the relative `expires_in` value and a monotonic clock, when one is given;
- where only an absolute expiry exists, subtract the existing 300-second credential margin (#7559);
- allow 60 seconds of future skew when verifying evidence, matching `MAX_FUTURE_SECS` and
  `MAX_FUTURE_MS` in `crates/sparq-attest`.

A host that pauses or slows the VM can stretch the DEK TTL. Local expiry bounds an honest host, not a
hostile one.

### Freshness and replay

Use a new random 32-byte nonce for each evidence request, but do not treat it as the protection. The
cloud services do not issue a challenge in the flows reviewed, so nobody on the release path is
known to check it.

- **AWS:** replay gains little. A copied document still returns a DEK encrypted to the original
  RSA key. Whether KMS enforces a maximum document age is **[U]**.
- **GCP and Azure:** the token is a bearer credential. A copy works elsewhere until it expires, as
  long as its audience and policy match. It must not leave the VM, and TLS must end inside it.
- **Our own verifiers** (preflight checks, clients) issue the nonce and compare it.

### Upgrades: allowing two measurements for a window

`NEW` and `OLD` are complete measurement sets, not single registers.

1. Build `NEW` reproducibly, publish its measurement, and have a second person compare it.
2. Allow `NEW` beside `OLD`.
3. Run `NEW` in a **release-check mode** that obtains a grant, unwraps a canary key and exits
   without opening the data directory. Run a wrong image as well and expect a refusal.
4. Drain `OLD` (#7548) and wait for a clean exit.
5. Detach the data volume from `OLD`, attach it to `NEW`, unlock and start. On Confidential Space,
   restore the final sealed snapshot instead.
6. Check readiness, then soak. Rolling back repeats steps 4 and 5 in the other direction, and is
   possible only while `OLD` is allowed and can still read the on-disk format.
7. Remove `OLD`. If it was withdrawn for a security defect, also replace the keys it could read, as
   described next.

The drain design lets a waiting process take the index lock on the same node. Two VMs cannot share
that volume, so the handover here has a gap: this is a volume move, not an overlapping lock wait. A
maximum window should be recorded in the change, because a forgotten `OLD` entry keeps an outdated
image trusted.

**Withdrawing a defective measurement.** A defective image may have exposed any key it held. A rewrap
keeps the same DEKs under a new KEK, so it does not help. Under `NEW`, with `OLD` removed and stopped:

1. create a new KEK version. On AWS, create a new KMS key and keep the old one as the
   [previous key](#rotating-the-aws-key), with attested `Decrypt` for `NEW` only;
2. rotate every pod's DEK and reseal the stored blobs (`rotate_dek` and the re-encryption pass in
   #7556), repeating until each pass is logged as complete;
3. replace the sealed volume's key by moving to a fresh volume, or by re-encrypting in place, and replace
   the key that authenticates the generation record;
4. take a new snapshot or sealed export, then expire the older ones. They still hold blobs and wrapped
   records under the old DEKs, and online snapshots pin those blobs;
5. remove the retired wrapped records, start the server without the old KEK, then disable that version or
   key. Until then, anyone who can use it can still open old wrapped keys.
   Anything not resealed becomes unreadable, backups included, so check steps 2 to 4 first.

This protects data written or resealed afterwards. It cannot protect ciphertext that someone already
copied together with a leaked key.

How to express two measurements:

| Cloud | Form | Trap |
| --- | --- | --- |
| AWS | One policy statement per version | Lists are ORed within a key and ANDed across keys **[S]** [condition logic][aws-iam-logic]. Lists for PCR4 and PCR12 would also admit old boot code with a new command line. |
| GCP | One IAM binding per image digest | The provider condition must still require production support and disabled debugging. |
| Azure | One `anyOf` entry per version | Only meaningful once the policy names a workload claim. |

**D7** rejects signer rules (Secure Boot PCR7, container signatures) as the default. They avoid a
policy change per release, but the same signer also vouches for older vulnerable images, and AWS
notes that excluding those needs a new certificate **[S]** [isolated AMIs][aws-isolated]. They remain
an option for fleets with a separate denial process.

## 5. Index at rest

### Options

| | Ephemeral key | Persistent sealed volume |
| --- | --- | --- |
| Key | Random at boot, held only in the VM | Random, wrapped by the KEK and released to an allowed measurement; replaced when a measurement is withdrawn for a defect |
| Process crash, same boot | Journal recovery | Journal recovery |
| VM reboot or replacement | Everything on the volume is lost; restore a snapshot | Unlock and recover |
| Volume or zone loss | Restore a snapshot | Restore a snapshot |
| KMS outage at boot | Can start empty, but cannot restore | Cannot start |
| Rollback by the host | The volume: no, its key is gone after a reboot. The restored state: possible at **every** boot, by whoever controls the snapshot store | Possible, by whoever controls the volume or the snapshot store |

**D6** prefers the persistent sealed volume on AWS, and on Azure once a workload claim is confirmed.
Confidential Space has only the ephemeral option.

### Sealed volume

- Use `dm-crypt` with authenticated encryption or `dm-integrity`, so changed sectors are detected
  instead of silently decrypting to noise. Put both `<data>/index` and `<data>/blobs` on it.
- Give the volume key its own wrapped record and context, for example scheme `volume` with the
  volume's id as the pod, so it cannot be exchanged with a pod DEK.
- Unlock from the measured boot image before the server starts. The operator must not be able to
  supply a passphrase path.
- `mmap` needs no change: the page cache holds plaintext in the VM's protected memory, and the block
  layer encrypts write-back.
- Disable swap, core dumps, hibernation and remote log shipping of request data. Any of them could
  copy plaintext out of the protected area.

Integrity checks detect altered sectors, not an older copy of the whole volume. The host could
present last week's disk, along with last week's ACLs. [Rollback](#rollback-and-the-generation-record)
covers this together with snapshots.

### Snapshots and the loss window

The server's online snapshots (#7557) go to `<data>/snapshots/<timestamp>/` on the **same volume**. Each
holds a plaintext copy of the index and a list of blob keys whose bytes stay pinned in the live blob
store. They help against operator error. They do not survive loss of an ephemeral volume, and must not
be copied off the VM as they are. The list's checksum detects truncation, not tampering, and
`restore-snapshot` accepts any retained timestamp, so an operator who can run it can bring back old
ACLs. The P2 design therefore needs a **sealed export**:

- a fresh DEK per snapshot, wrapped with a context that names the snapshot and instance;
- fixed-size authenticated chunks, whose associated data covers snapshot id, position and a final
  marker, so truncation or reordering is detected;
- a sealed manifest of index files and blob keys, uploaded last with create-only semantics;
- retention of every referenced blob for as long as the snapshot exists. With object-store blobs
  the bytes survive a VM loss, but a blob deleted after the snapshot would leave the restored index
  pointing at nothing.

With an ephemeral volume, the loss window is every write acknowledged since the **last snapshot whose
upload completed**. That includes creations, deletions and ACL changes, so an access revocation can
be undone by a restore. An upload interval bounds this only while uploads succeed: readiness should
report the age of the last completed export, and a planned stop should export after draining.
Blobs written after that snapshot remain in the object store as unreferenced ciphertext until the
reconciler removes them.

If no plaintext is written outside the encrypted volume, persistent media is expected to hold only
ciphertext plus metadata: object names and sizes, timestamps, snapshot frequency, and wrapped-key
labels such as pod identifiers. That expectation needs a test that searches detached media for
planted markers.

### Rollback and the generation record

An old sealed snapshot is still authentic: its DEK, chunk data and manifest all verify. The sealed
export therefore proves that an allowed server wrote a snapshot, but not that it is the latest one. With
an ephemeral volume the server restores at every boot, so whoever controls the snapshot store could
delete newer manifests, or offer an older one, and bring back access that was since revoked. An old copy
of a persistent volume has the same effect.

The design adds a **generation record**, kept outside both the volume and the snapshot store:

- It names the server instance, a sequence number, and the digest of the latest manifest (for a volume,
  the latest index generation). It is authenticated under a key released only to an allowed measurement.
- The server updates it under a compare-and-set condition after a manifest upload completes. Only then
  does the export count as complete for the loss window and for readiness.
- For a volume, the server updates it after recovery and before serving, then at a configured interval,
  and at a clean stop, each time with a generation that is already durable on the volume. Readiness
  reports the age of the last update.
- A restore, `restore-snapshot` included, accepts exactly the manifest the record names. A volume is
  accepted at that generation or newer, never older.
- If the record is missing, unreadable, or names something the store no longer has, freshness is
  **unknown** and the server refuses to start. An empty start is the same case: a store that was wiped
  must not look like a first boot.
- Restoring an older state on purpose, or starting empty, needs an approval that names the exact
  snapshot. The administrators of the key's project issue it, not the VM's operators, and it is logged
  outside the VM. Afterwards, review access changes made since that snapshot.

**What remains for a volume.** Between two updates the record lags behind the disk. Whoever controls the
volume can present any copy taken since the last update, and it is accepted, so access revoked since then
comes back. The update interval bounds this window only while updates succeed. Waiting for the record
before acknowledging a change that removes access would close it for revocations, but would make those
writes fail whenever the record's store is down. Task 11 decides between the two.

**What remains in every case.** The record is only as fresh as its store. Whoever can roll back both the
record and the snapshots can still present a consistent old state, so the record belongs with the KEK, under
other administrators than the VM and the snapshots, with versioning and a retention lock. The server cannot
detect the rollback of both. Until the record exists, any restore must be treated as a possible rollback.
The evaluation recipe keeps nothing across boots, so it neither has this problem nor tests it.

## 6. Threat model

### What the design is intended to reduce

Subject to a correct policy, an image without a login path, and the platform behaving as documented:

- reading the index, DEKs or KEK by logging in to the host, attaching the volume elsewhere, or
  copying a backup;
- starting a modified server, or one with different baked-in settings, and receiving the KEK;
- on CPU-attested platforms, reading guest memory from the host.

### Residual trust

- **Owners of the key's project or account.** Attestation gates the workload's access. It does not
  remove access that an administrator has already. In the project that holds the KEK, an owner can
  decrypt a wrapped key directly, or replace it with one they know, with no VM, attestation or policy
  change involved. Keep the KEK in a separate project **(D9)**, give the people who run the VM no role
  there, and check that their own decrypt is refused. Google advises leaving such a project without a
  project-level owner **[S]** [separation of duties][gcp-sod]. The key project's owners, and administrators of
  a folder, organisation or payer account above both, remain trusted.
- **Policy administrators.** Whoever can edit the key policy, identity provider or release policy can
  allow a new measurement. This is the most direct route for a tenant administrator. Keep these with
  the KEK, require two people for changes, alert on every change, and exclude the people who run the VM.
  Azure offers an irreversible immutable policy **[S]**, but that would also block the upgrade
  procedure in §4.
- **Build pipeline.** A measurement identifies an image; it does not say the image is safe. Someone
  who controls the build, registry or a dependency can produce an "allowed" one.
- **Hardware vendor and cloud.** CPU root keys, firmware, the attestation service, KMS and the token
  issuer are all trusted. For NitroTPM and Nitro Enclaves, AWS is both cloud and attester.
- **Key material in the server process.** The recipe's KEK stays in an open memory file, because the
  `local` provider rereads it by path. A defect that let a client read arbitrary files as the server
  could read it. The attested provider in §4 holds no such file.
- **The application.** Authorization bugs, admin routes, a compromised identity provider, or a user
  with Control access still expose data. Admin tokens should be released like the KEK, never placed
  in instance metadata.
- **First key creation.** The KEK must be generated inside the protected environment or the KMS. One
  that an operator created and imported may still be known to that operator.
- **Clients.** A browser cannot tell from ordinary TLS that it reached an attested server. If the TLS
  key is held outside the VM, whoever holds it can read traffic. Binding the certificate key to
  evidence that a client checks is later work.

### Side channels and physical attacks

- Memory encryption does not hide access patterns, page faults, cache contention, timing, network
  sizes or object-store requests. The server is not constant-time, and an index lookup is
  data-dependent. Assume that a hostile host can learn some information about queries.
- Published interposer attacks target the memory bus of confidential-computing systems:
  [TEE.fail][teefail], [Battering RAM][battering] and [BadRAM][badram]. AMD's bulletin for the DDR5
  work treats physical attacks as outside its threat model and offers no mitigation **[S]**
  [AMD-SB-3040][amd-3040]. A physical attacker at the provider is therefore out of scope here too.
- Firmware versions matter. The release policy should require current platform status where the claims
  allow it, and that can take a fleet out of service when a baseline moves. Google, for example,
  announced a date after which attestation stops for older Confidential Space images **[S]**
  [bulletins][gcp-bulletins].
- Dedicated tenancy may reduce co-tenant exposure. It does not address the provider.

### Not addressed

Denial of service, deletion of keys or volumes, traffic analysis, a rollback of both the generation
record and the data it covers, a rollback of a volume to a copy made since the last record update (§5),
and metadata visible to storage and KMS audit logs. This design is not query over encrypted data; #2567
covers that.

### Wording for users

Do not write that administrators cannot read data. A supportable sentence names its conditions, for
example: "On platform X, with image measurement Y and key policy Z, the KEK is configured to be
released only to that measurement; people who can change Z, and vendor X, remain trusted."

## 7. Evaluation recipe

[`deploy/gcp/confidential-space/`](../deploy/gcp/confidential-space/README.md) holds setup, policy
and launch scripts, an image definition and a boot shim. **It has not been run on Google Cloud.**

The shim fills in for the missing attested provider. It exchanges the launcher's token, obtains a KEK
that was generated inside the workload and stored only as Cloud KMS ciphertext, passes it to the
`local` provider through an anonymous memory file, and replaces itself with the server.

Choices within the recipe:

- **The KEK has its own project.** The scripts take `KEY_PROJECT` and `VM_PROJECT` and refuse the same
  value for both, unless a demo flag is set, which prints what is lost. The identity pool sits with the
  key, because whoever edits it decides which images count. A separate check has the VM operator try
  to use the key directly, which must be refused. Google words a refusal the same way for a key that does
  not exist, so the key's owner has to confirm the tested name.
- **All settings are baked into the image**, so the digest that the KMS binding names also covers the
  issuer and base URL. The launch policy refuses changes to the command, environment, capabilities,
  cgroup access, mounts and log redirection. Other launcher metadata stays with the operator, such as
  the shared-memory size, non-root mode and additional service accounts **[R]**
  [launch spec][gcp-launcher].
- **The scripts mark what they create.** Setup refuses an existing resource without the mark, and teardown
  lists what it will delete and leaves anything unmarked alone.
- **The VM has its own network**, whose only ingress rule admits Identity-Aware Proxy. Administrators of
  the VM's project can change that rule and see the plain HTTP traffic.
- **The provider condition checks the platform; an IAM binding checks the digest.** Allowing and
  revoking a version is then one binding each.
- **Attestation happens once per boot.** The shim has no renewal, so revocation does not affect a
  running server. This is a limit of the shim, not of §4.
- **Core dumps are limited to zero** before the KEK is obtained, for the shim and the server. Linux
  ignores that limit when dumps are piped to a handler; how the production image is configured is
  **[U]**.
- **Synthetic data only.** There is no TLS inside the VM and no durable storage.

Acceptance needs two separate runs, because the shim cannot restart its server:

1. **Release run**, Confidential Space, with separate projects and people: unlisted digest refused,
   listed digest serves, the VM operator's own decrypt refused, revoked digest refused at the next boot.
2. **Durable conformance run**, plain Confidential VM of the same machine type:
   `PSS_SPARQ_BACKEND=durable` with the conformance harness, plus the overhead comparison #7191 asks
   for. Measurements belong in that pull request, not here.

Together they do not show a durable attested server. That claim waits for the AWS target.

## 8. Reusing `proof-methods/tee`

The server normally **produces** evidence, and the cloud verifies it. We verify evidence in three
other places: release tests, a deployment preflight, and clients later.

The verifiers are in the leaf crate [`sparq-attest`](../crates/sparq-attest/README.md) (**D8**), which the
server's crates and the separate `proof-methods` workspace both use. It has no proof dependency.

| Part | Where | Reuse |
| --- | --- | --- |
| `nitro::verify` | `sparq-attest` | Nitro document signature, chain and age. NitroTPM documents need their own fixtures before use, since their measurements differ. |
| `confidential_space::verify_token`, `Jwks`, `TrustPolicy` | `sparq-attest` | Token signature, time and policy checks |
| `confidential_space::TokenRequest` | `sparq-attest` | The request to the launcher socket. The synchronous `TokenAttester` and its HTTP framing stay in `proof-methods/tee`; the server needs an async client. |
| `gcp/build-image.sh`, `gcp/run.sh` | `proof-methods/tee` | Deterministic image assembly; VM flags for the recipe |

## 9. Follow-up tasks

Each is scoped to one crate or directory. File them as issues after this record is reviewed.

| Order | Scope | Task | Done when |
| --- | --- | --- | --- |
| 1 | `deploy/gcp/confidential-space` | Perform the release run and record the evidence. | Refusal, release, the operator's refused decrypt and revocation are each observed; teardown leaves nothing billable. |
| 2 | `crates/sparq-lws-core/conformance` | Durable suite on a plain Confidential VM. | The durable leg passes; overhead is reported in the pull request. |
| 3 | new `crates/sparq-attest`, `proof-methods/tee` | Extract the platform verifiers. | Existing vectors pass in both places and the crate has no proof dependency. |
| 4 | `crates/sparq-lws-crypt` | `attested` module: traits, wrapper, errors, cache. | Fake-clock tests cover renewal, single flight, expiry, denial, and forwarding of `check_kek` and, where supported, `rewrap`. |
| 5 | `crates/sparq-lws-crypt` | Cloud KMS provider and Confidential Space release backend (built). | Stub-server tests pass and context mismatch is refused. |
| 6 | `crates/sparq-lws-crypt` | AWS instance credentials, `Recipient` and CMS decryption, NitroTPM source. | A null `Plaintext` is required when attestation is on; malformed CMS is refused; `rewrap` is refused and rotation issues new DEKs. An optional previous key only unwraps: records under either key open, a third key is `WrongKek`, and no data key is requested from the previous one. |
| 7 | `crates/sparq-lws-crypt` | Azure release backend with local wrapping. | Live claim paths are recorded first; a separate provider id is used. |
| 8 | `crates/sparq-lws-core` | Settings, release-check mode, grant and export age in readiness. | A refused measurement stops startup before the data directory is opened. |
| 9 | `crates/sparq-lws-core` | Sealed snapshot export and restore over `sparq-lws-blob-object`. | Truncated, reordered and mixed snapshots are refused; referenced blobs are retained; a restore whose freshness is unknown is refused. |
| 10 | `deploy/aws` | Attestable image with sealed volume and the key policy in §4. | Reboot recovers acknowledged writes; an unlisted image cannot unlock the volume. An administrator and the server's role, both without an attestation document, are each refused `Decrypt`, `GenerateDataKey`, `Encrypt`, `ReEncrypt`, `CreateGrant` and `ReplicateKey`; so is a document with one wrong PCR. |
| 11 | `crates/sparq-lws-core` | Generation record for volumes and snapshots. | Refused: an older snapshot, a volume older than the record, a missing record and an unapproved empty start. An approved older restore is logged. The volume window is measured, and whether revocations wait for the record is decided. |
| 12 | `crates/sparq-lws-core`, `deploy/aws` | Procedure for withdrawing a defective measurement. | On AWS, a server with the new and previous keys boots on old records, reseals them, and then boots without the previous key. After it, neither the old KEK nor a DEK or volume key from before it opens any live data or retained snapshot. |

Tasks 4 to 6 and 12 depend on #7556 and build on #7559. Task 9 builds on #7557, and is not safe to rely on
before task 11. Both #7557 and #7559 have merged. Task 10 depends on #7548.

## 10. Not confirmed

- Exact wording of every page marked **[S]**, because those pages could not be opened.
- Whether KMS limits the age of an attestation document or checks its nonce.
- Whether NitroTPM documents verify unchanged with `nitro::verify`.
- Whether an Azure Confidential VM token carries PCR claims beside its isolation claims, and which of
  the two documented claim paths is live.
- MAA token lifetime: the vendor FAQ and the claims page appear to differ **[S]** [FAQ][az-faq],
  [claims][az-claims].
- Crash-safe writable block storage for confidential containers on ACI, and the current status of AKS
  Confidential Containers.
- Any workload-gated Cloud KMS path for a plain Confidential VM.
- How the AWS key policy in §4 behaves in practice. It is derived from the API model and general policy
  evaluation rules, and has not been tested against KMS.
- The core-dump handler configured in the production Confidential Space image.
- The live value of the TDX hardware claim. Google's claims page gives `GCP_INTEL_TDX`, as does this
  repository's verifier; another Google page appears to use a shorter form **[S]**
  [assertions][gcp-assertions].
- How quickly a changed workload identity condition takes effect.
- Machine-type, zone and quota availability for the recipe, and the recipe itself.

[aws-kms-model]: https://raw.githubusercontent.com/boto/botocore/develop/botocore/data/kms/2014-11-01/service-2.json
[aws-enclave-cond]: https://docs.aws.amazon.com/kms/latest/developerguide/conditions-nitro-enclave.html
[aws-tpm-cond]: https://docs.aws.amazon.com/kms/latest/developerguide/conditions-nitro-tpm.html
[aws-ct-tpm]: https://docs.aws.amazon.com/kms/latest/developerguide/ct-nitro-tpm.html
[aws-tpm-tools]: https://github.com/aws/NitroTPM-Tools/tree/7ef1facac1fed0c989b49f5086f297b678653f77
[aws-attestable]: https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/attestable-ami.html
[aws-isolated]: https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/working-with-isolated-amis.html
[aws-zero-op]: https://aws.amazon.com/blogs/web3/zero-operator-access-for-self-managed-databases-using-ec2-instance-attestation/
[aws-enclave-concepts]: https://docs.aws.amazon.com/enclaves/latest/user/nitro-enclave-concepts.html
[aws-snp]: https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/snp-requirements.html
[aws-iam-logic]: https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_policies_condition-logic-multiple-context-keys-or-values.html
[az-skr]: https://learn.microsoft.com/en-us/azure/confidential-computing/concept-skr-attestation
[az-policy]: https://learn.microsoft.com/en-us/azure/confidential-computing/skr-policy-examples
[az-aci]: https://learn.microsoft.com/en-us/azure/confidential-computing/skr-flow-confidential-containers-azure-container-instance
[az-faq]: https://learn.microsoft.com/en-us/azure/attestation/faq
[az-claims]: https://learn.microsoft.com/en-us/azure/attestation/claim-sets
[gcp-grant]: https://docs.cloud.google.com/confidential-computing/confidential-space/docs/create-grant-access-confidential-resources
[gcp-sod]: https://docs.cloud.google.com/kms/docs/separation-of-duties
[gcp-claims]: https://docs.cloud.google.com/confidential-computing/confidential-space/docs/reference/token-claims
[gcp-assertions]: https://docs.cloud.google.com/confidential-computing/confidential-space/docs/reference/attestation-assertions
[gcp-launcher]: https://github.com/google/go-tpm-tools/tree/59535b13909b699e203465b981be241a42f160ab
[gcp-cs-sec]: https://docs.cloud.google.com/docs/security/confidential-space
[gcp-images]: https://docs.cloud.google.com/confidential-computing/confidential-space/docs/confidential-space-images
[gcp-kms]: https://cloudkms.googleapis.com/$discovery/rest?version=v1
[gcp-vm-claims]: https://docs.cloud.google.com/confidential-computing/confidential-vm/docs/token-claims
[gcp-compromised]: https://docs.cloud.google.com/docs/security/compromised-credentials
[gcp-bulletins]: https://docs.cloud.google.com/confidential-computing/confidential-space/docs/security-bulletins
[teefail]: https://tee.fail/
[battering]: https://batteringram.eu/
[badram]: https://badram.eu/badram.pdf
[amd-3040]: https://www.amd.com/en/resources/product-security/bulletin/amd-sb-3040.html
