---
name: e2ee-ng
description: Build the low-level primitives of the NextGraph-style E2EE-queryable profile for sparq with the opt-in sparq-e2ee-ng crate — deterministic capability encoding with strict read/publish/admin separation, recipient-wrapped secrets (X25519 sealed-box), randomized padded block/commit envelopes (XChaCha20-Poly1305) under a domain-separated HKDF-SHA-256 key schedule, an object chunker that splits a large object into Merkle-linked multi-block sets, Ed25519 author/publisher/admin signatures, signed epoch transitions (the revocation mechanism), a fail-closed deterministic-CBOR codec with explicit parser limits, and golden test vectors. Use when constructing/parsing capabilities, sealing/opening encrypted blocks or chunked multi-block objects, minting commit ids, or authoring epoch transitions for the E2EE-NG profile. RESEARCH-GRADE, NOT externally audited — every confidentiality/integrity/authorization/revocation property is designed/intended, not proven; production use is gated by sq-qhy4. Also covers the client/broker protocol (broker_protocol module) and the opaque broker crate sparq-e2ee-ng-broker with its daemon sparq-e2ee-ng-brokerd. The sync client, CRDT, and materialization are NOT implemented here, and it does NOT make SPARQL run over ciphertext (querying stays local over decrypted, materialized state).
---

# sparq-e2ee-ng — E2EE-NG profile primitives (capability / envelope / epoch)

`sparq-e2ee-ng` implements the low-level cryptographic **primitives** of the
NextGraph-style **E2EE-queryable profile** designed in
[`research/e2ee-nextgraph-variant-gpt56-2026-07.md`](../../research/e2ee-nextgraph-variant-gpt56-2026-07.md)
(program `sq-tag1q`). In that profile an RDF dataset is a local-first repository:
encrypted content-addressed blocks carry a causal DAG of encrypted commits; an
always-on broker stores and routes *opaque* blocks but never sees a SPARQL
request. This crate is the **capability / envelope / epoch** layer that everything
else is built on.

<!-- privacy-claims-allow: The whole "Maturity" block is a NEGATIVE/scoped honesty caveat
     (explicitly denies any proven soundness/privacy claim, states designed/intended only,
     and names the sq-qhy4 gate) — not an achieved-property claim. -->
> **Maturity (read first).** RESEARCH-GRADE and **externally UNAUDITED**. Every
> confidentiality, integrity, authorization, revocation, and convergence property
> is **designed/intended, NOT proven** — the construction has had no external
> cryptographic review. The v0 suite name is a placeholder; production suite
> selection + the soundness review are gated by **`sq-qhy4`**. This crate does
> **not** claim cryptographic soundness or zero-knowledge, and it does **not**
> turn SPARQL into ciphertext-side evaluation: the profile keeps querying *local*
> over decrypted, materialized state. It has the primitives and the client/broker
> protocol (design §8.4); the sync client, CRDT, and materialization layers (design
> §6, §8.5) are **not** in this crate. Encryption + key material live **only** behind
> this crate: `sparq-core` / `sparq-engine` / `sparq-substrate` never link a cipher.

## Quickstart

The crate is in-workspace, `publish = false`, so depend by path:

```toml
[dependencies]
sparq-e2ee-ng = { path = "crates/sparq-e2ee-ng" }
```

Seal a block and open it (the round-trip fails closed on any wrong scope):

```rust
use sparq_e2ee_ng::envelope::{seal_block_random, open_block, BlockContext, ObjectKind};
use sparq_e2ee_ng::ids::{RepoId, BranchId, Epoch, ObjectId, Secret32};

let k_read = Secret32::random();                 // branch read secret K_read
let ctx = BlockContext {                         // repo/branch/epoch/kind are AD-bound,
    repo: RepoId::random(),                       // NOT serialized into the envelope
    branch: BranchId::random(),
    epoch: Epoch(0),
    kind: ObjectKind::Operation,
};
let object = ObjectId::random();
let env = seal_block_random(&k_read, &ctx, &object, 0, 1, b"CRDT op bytes")?;
let pt = open_block(&k_read, &ctx, &env)?;        // wrong repo/branch/epoch/chunk => Err
assert_eq!(pt, b"CRDT op bytes");
# Ok::<(), sparq_e2ee_ng::Error>(())
```

Mint the three separated capabilities and sign the public grant with an admin key:

```rust
use sparq_e2ee_ng::capability::{base_grant, Capability, Validity};
use sparq_e2ee_ng::ids::{RepoId, BranchId, Epoch, TopicId, Secret32};
use sparq_e2ee_ng::sign::SecretSigningKey;

let admin = SecretSigningKey::generate();
let publisher = SecretSigningKey::generate();
let g = base_grant(RepoId::random(), BranchId::random(), Epoch(0), TopicId::random(),
                   Validity { not_before: 0, not_after: u64::MAX }, vec!["wss://b".into()]);

let read  = Capability::new_read(g.clone(), Secret32::random())?;          // {read}
let write = Capability::new_write(g.clone(), Secret32::random(), &publisher)?; // {read,publish}
let adm   = Capability::new_admin(g, &admin)?;                             // {admin}, distinct sk_admin
read.validate()?; write.validate()?; adm.validate()?;                     // separation invariants
# Ok::<(), sparq_e2ee_ng::Error>(())
```

## Talk to a broker

`broker_protocol` has the messages and `BrokerClient`, a session without IO. The caller moves
frames through a `BrokerTransport`. This runs against a broker in the same process; for a remote
one, wrap a TLS stream in `StreamTransport::new(stream, max_frame)`.

```rust
use std::sync::{Arc, Mutex};
use sparq_e2ee_ng::broker_protocol::{
    AdmissionGrant, BrokerClient, BrokerTransport, Incoming, OpaqueBlock, PublishEvent, Request, Response,
};
use sparq_e2ee_ng_broker::{Broker, BrokerConfig, MemoryTransport};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn call(link: &mut impl BrokerTransport, client: &mut BrokerClient, (id, frame): (u64, Vec<u8>)) -> Result<Response> {
    link.send(&frame)?;
    loop {
        match client.receive(&link.recv()?.ok_or("no answer in time")?)? {
            Incoming::Reply { request_id, response: Response::Error(e) } if request_id == id => {
                return Err(format!("refused: {e:?}").into())
            }
            Incoming::Reply { request_id, response } if request_id == id => return Ok(response),
            _announcement => {}
        }
    }
}

let broker = Arc::new(Mutex::new(Broker::new(BrokerConfig::default())?));
let mut link = MemoryTransport::connect(broker, || 1_000)?;     // the clock: unix seconds
let mut client = BrokerClient::new(8 << 20);                    // largest frame we accept
let hello = client.hello();
call(&mut link, &mut client, hello)?;

// The admin signs who may publish to the topic. The grant names no repository or branch.
let grant = AdmissionGrant::sign(&admin, topic, epoch, Some(&publisher.public()), validity)?;
let open = client.open_with_grant(grant, &publisher)?;          // readers: Request::OpenRepo { auth: None, .. }
call(&mut link, &mut client, open)?;

let root = OpaqueBlock::from_envelope(&env)?;                   // `env` from `seal_block_random`
let event = PublishEvent::sign(&publisher, topic, epoch, root.commit_id(), root.id());
let put = client.request(&Request::BlocksPut { topic, blocks: vec![root] })?;
call(&mut link, &mut client, put)?;
let publish = client.request(&Request::PublishEvent(event))?;
call(&mut link, &mut client, publish)?;
```

- Every request may be repeated: `abandon` the id of a lost one and send it again.
- `TopicSyncReq` pages through announcements and block ids after a `Cursor`; `TopicSub` pushes
  `Incoming::Event`s. Where frames can be lost, resume from the cursor of a `SyncResp`, not of
  an event. `more: false` means the broker has nothing further, not that you have everything.
- Ask again for the `deferred` ids of a `Blocks` or `Commits` answer; they did not fit.
- `BrokerClient` checks answers against requests, block and commit ids, and announcement
  signatures. Checking grants, opening blocks, following parents and bounding a sync stay with you.
- Pin a topic when you create it (`Request::PinRepo`). A topic that was never pinned is
  forgotten once its blocks expire, and whoever opens it next becomes its admin. Anyone who
  ever knew the topic id can do that.
- The announcer of a commit need not be its author. Judge the author by the commit's signature.
- To rotate, send `Request::EpochAdvance`. Subscribers of the old topic get `TopicRetired`
  without the new topic, which they must learn from their new capability. The notice is unsigned:
  stop publishing, but verify the transition commit before you act on it. It is in the new topic,
  so you need the new capability for that. The new topic is pinned only if the old one is pinned
  at that moment; otherwise pin it. If the old topic may have expired, open it with an admin grant first, or a removed publisher can bring it back.

Run the daemon (needs a TLS proxy in front; `--help` lists the limits):

```sh
cargo run -p sparq-e2ee-ng-broker -- --listen 127.0.0.1:9425 \
  --journal ./broker.journal --admin-key <64 hex digits>
```

Without `--journal` it stores in memory only, and without `--admin-key` anyone who can connect
can create topics. The journal is one append-only file; a change is acknowledged after it is
synced to disk. The daemon writes the file anew at every start, before it serves anything, and
again when most of it is history, so it needs room for a second copy. It checks for that once a
minute. Until then the file grows with every change, also with repeated uploads and pin changes that
add no stored bytes, and it still holds expired blocks. After a failed write the daemon refuses
changes until that pass has written a new file. A last record that is incomplete or fails its
checksum is dropped with a message; other damage stops the start.

All blocks are also held in memory. Bookkeeping adds to `--max-total-bytes`: with the smallest
blocks, plan for three times as much. Messages come on top. Unsent answers with blocks take at
most `--max-unsent-bytes` over all connections; when that is full, requests for blocks wait, and
after `--write-timeout-secs` their connection is closed. Each connection can add about 512 bytes
times `--max-ids-per-request`, and one that may publish also one `--max-message-bytes`.

A few connections can therefore hold up all fetching: `--max-unsent-bytes` divided by
`--max-message-bytes`, eight by default, if they ask for large answers and do not read them. This
lasts up to `--write-timeout-secs`, 30 by default, and they can reconnect and repeat it. All other
requests go on. A limit per address in the proxy helps only if it is below that number, and not
against several addresses. To rule it out, set `--max-unsent-bytes` to `--max-connections` times
`--max-message-bytes` and have that much memory.

Unpinned blocks expire after `--unpinned-ttl-secs`; full quotas refuse uploads and never evict. One
client can take all `--max-connections`, so limit connections per address in the proxy. A connection
must finish its `Hello` within ten seconds.

The log has no topic, key, block or commit id. The broker itself still sees them, with sizes and
timing. It can tell which topics belong to one repository, because every grant carries the
repository's admin key; a reused publisher key and an epoch advance show the same.

## Features / public API surface

- **`ids`** — 32-byte public identifiers (`RepoId`/`BranchId`/`TopicId`/`BlockId`/
  `ObjectId`/`CommitId`/`CapId`/`AuthorKeyId`), `Epoch`, and the zeroizing
  `Secret32`. Every "random" id is drawn from a CSPRNG and is **not** derived from
  plaintext/ciphertext (no convergent-encryption leakage).
- **`cbor`** — a minimal **deterministic** CBOR codec (RFC 8949 core deterministic:
  shortest ints, definite lengths, strictly-ascending map keys) with a fail-closed
  `Reader` enforcing explicit `Limits` (max string/array/map/depth), rejecting
  non-canonical encodings + trailing bytes, and skipping negative-int extension keys
  while rejecting unknown mandatory ones.
- **`suite`** — algorithm agility with one bound v0 suite (`SUITE_V0`) and
  `check_suite`; `aead_seal`/`aead_open` (XChaCha20-Poly1305).
- **`keyschedule`** — domain-separated HKDF-SHA-256: `object_key` (binds K_read to
  repo/branch/epoch/object), `block_key`, `wrap_key`.
- **`sign`** — `SecretSigningKey` / `PublicVerifyingKey` (Ed25519) for the three
  separated authorities.
- **`wrap`** — recipient-wrapped secrets: `wrap`/`unwrap` + `WrappedSecret`
  (X25519 ECDH → wrap key → AEAD; fresh ephemeral key + nonce per wrap). This is
  ephemeral-*static* ECDH: **not forward-secret** — compromise of the recipient's
  long-term private key exposes previously recorded wraps.
- **`capability`** — `PublicGrant` (deterministic encode/decode, `cap_id`,
  admin `sign`/`verify`, exercise-time `check_epoch`, and a **branch set**: `ScopedBranch` +
  `branch_scope`/`set_branch_scope`/`covers_branch`), `Capability`
  (`new_read`/`new_write`/`new_admin`, `validate`,
  `encode_secret` → `Zeroizing<Vec<u8>>`/`decode_secret`),
  `wrap_capability`/`unwrap_capability` (the
  typed §4.2 secret-transfer path: encode-secret + recipient-wrap under the fixed
  `CAPABILITY_WRAP_AAD`, plaintext never handed to the caller), and `delegate`
  (narrow-only).
- **`envelope`** — `BlockEnvelope` (`seal_block`/`seal_block_random`/`open_block`,
  padded to `PAD_CLASSES`, `digest`/`commit_id`) and `Commit` (author `sign`/`verify`,
  `encode`/`decode`).
- **`object`** — the object chunker for objects too large for one block:
  `seal_object`/`seal_object_with` split a plaintext into randomized leaf blocks
  and link them with internal **Merkle node** blocks whose child links
  (`{block id, chunk index, SHA-256(child envelope)}`) are authenticated *inside*
  the encrypted parent; `open_object` / `SealedObject::open` verify the whole tree
  and reassemble. `ObjectLayout` shapes it (`chunk_size`/`arity`), `ObjectLimits`
  bounds an untrusted block set, and `SealedObject::merkle_root`/`commit_id` is
  the root block's digest. For reproducible wire vectors,
  `seal_object_deterministic(k_read, ctx, object, plaintext, layout, block_material)`
  accepts a callback `FnMut(u64) -> (BlockId, [u8; 24])`: it receives each chunk
  index once (leaves first, internal nodes bottom-up, root index 0 last) and
  supplies its explicit id and nonce. The result is still root-first. Supply
  distinct block ids and never reuse a nonce under the same derived block key
  for different plaintexts; use the randomized APIs for production.
- **`broker_protocol`** — `Request`/`Response`/`WireLimits`/`ErrorCode`, `OpaqueBlock`,
  `Cursor`; the signed `AdmissionGrant`/`OpenAuth`/`PublishEvent`/`EpochAdvance`; and
  `BrokerClient`, `Incoming`, `BrokerTransport`, `StreamTransport`, `FrameBuffer`. For servers,
  `peek_request_id` and `peek_asks_for_blocks` read only the start of a frame.
- **`epoch`** — `EpochTransition` (`sign`/`verify`, monotonic-epoch check,
  `HistoryPolicy::{ForwardOnly, HistoryRekeyed}`) — the revocation mechanism.

## Gotchas

- **Secrets never go on the wire in the clear.** `K_read` and private keys live in
  the secret-bearing `Capability::encode_secret` output (a bearer secret) — wrap it
  with `wrap` before it leaves protected local storage. That output is a
  `zeroize::Zeroizing<Vec<u8>>` written into one pre-reserved buffer (no secret
  CBOR fragments, no reallocation), so it erases itself on drop — keep it in that
  wrapper; copying it into a plain `Vec` (`.to_vec()`, `(*buf).clone()`) leaves an
  un-erased copy. Prefer
  `wrap_capability`/`unwrap_capability`: same two steps, but the AAD is the fixed
  `CAPABILITY_WRAP_AAD` (so a capability wrapping cannot be confused with a DEK or
  bare-`K_read` wrapping made under a caller-chosen label), the capability is
  `validate`d before it is wrapped, and the plaintext is zeroized rather than
  handed to you. `PublicGrant::encode`
  carries **no** secret field and `PublicGrant::decode` **rejects** a
  secret field if one is present.
- **`PublicGrant` and `EpochTransition` are for members, not for a broker.** Both name the
  repository and branch. Give a broker an `AdmissionGrant` and an `EpochAdvance` instead.
- **The opaque header is AD-bound, not serialized.** `open_block` needs the same
  `BlockContext` (repo/branch/epoch/kind) used to seal; those fields are
  authenticated but never appear in `BlockEnvelope` (design §5). A wrong context
  fails closed as `Error::Decrypt`.
- **A chunked object's block set is exact, and chunk 0 is the root.** `open_object`
  wants *exactly* the object's blocks (root included) — an extra, missing, or
  duplicated block is rejected, not ignored, so filter a larger store by
  `object_id` first. Only the Merkle root may occupy `ROOT_CHUNK_INDEX` (0), and a
  child that disagrees with the digest/position its encrypted parent recorded fails
  with `Error::Integrity` *before* its plaintext is used. Chunking is deliberately
  **not** content-defined: boundaries and block ids never derive from plaintext, so
  cross-object deduplication is intentionally sacrificed (design §2).
- **Revocation is not retroactive.** An `EpochTransition` mints a fresh topic/key
  set and re-keys *future* writes; it cannot erase plaintext or keys a former member
  already obtained. `HistoryPolicy` is an honest disclosure of that, not a secrecy
  guarantee.
- **Delegation only narrows.** `delegate` rejects any child grant that widens the
  branch set, authority set, validity window, or epoch bound relative to its parent.
  The epoch bound is the child's own signed `PublicGrant::max_epoch` ceiling — the
  child keeps the parent's exact `epoch`, so a narrowed grant never claims an epoch
  that disagrees with the topics it carries.
- **`max_epoch` is enforced only where you call `check_epoch`.** `verify` checks
  the admin signature, not the epoch: a signed grant past its `max_epoch` still
  verifies. This crate never sees a "current epoch", so a client that admits a grant must also call `PublicGrant::check_epoch(current)`,
  which accepts the inclusive range `epoch ..= max_epoch` (unbounded above when
  `max_epoch` is `None`) and otherwise fails with `Error::EpochOutOfRange`.
- **A branch set is authorization, not key distribution.** A grant is scoped to one
  or more branches (`Delegation::branches` selects a subset out of the parent's set;
  `None` inherits it), and each branch in scope carries its own epoch-specific topic,
  so delegation never invents routing material and re-delegation can never recover a
  branch an ancestor dropped. But a `Capability` still bears exactly **one** branch
  read secret (design §8.2 field 10), so a multi-branch grant needs the other
  branches' key material delivered separately — per §4.2, "cryptographic key
  possession remains necessary; the signed grant alone is not a decryption key". The
  set is canonical (ascending, primary = lowest, topics distinct) and is admin-signed;
  a single-branch grant omits the field and encodes exactly as it always did.
- **Determinism is load-bearing.** `cap_id` and `CommitId` are hashes of canonical
  bytes; the golden vectors in `tests/vectors.rs` pin the exact wire format. A
  change to those bytes is a wire-format break, not a refactor. Set-valued fields
  are canonical on the wire and rejected otherwise: a `Commit`'s `parents` encode
  strictly ascending with duplicates removed (an in-memory list in any order is
  canonicalized by `encode`/`signing_bytes`), and `Commit::decode` fails with
  `Error::NonCanonical` on a reordered or duplicated parent list — so permuting
  or duplicating parents (other fields unchanged) gives identical `encode` and
  `signing_bytes` output. This is not a unique encoding: the decoder ignores
  unknown map keys, so other plaintexts can decode to the same signed commit.
  Nor is `CommitId` unique: sealing is randomized, so sealing the same commit
  bytes twice gives two envelopes and two `CommitId`s that both decrypt and
  verify. Commits written by
  older code with unsorted or duplicate parents no longer decode.

## Learn more

- Design record: [`research/e2ee-nextgraph-variant-gpt56-2026-07.md`](../../research/e2ee-nextgraph-variant-gpt56-2026-07.md)
- Broker crate: [`crates/sparq-e2ee-ng-broker`](../../crates/sparq-e2ee-ng-broker/README.md).
- Complementary simpler baseline (Profile CS) + threat-model handoff: design §3, §9.
- The vetted-crypto, standards-interop sibling for *signing* RDF (not confidentiality):
  [`verifiable-credentials`](../verifiable-credentials/SKILL.md).
