<!-- [GPT-5.6] Design/spec record for the NextGraph-style E2EE-queryable variant. -->

# E2EE-queryable RDF, variant NG: encrypted local-first repositories

**Status:** design and embedded specification draft, partly implemented as an opt-in,
research-grade crate, `crates/sparq-e2ee-ng`: the `capability`, `envelope`, `object`,
`epoch`, `broker_protocol`, `repo` and `crdt` modules (§4, §8.2–§8.4), with the broker in
`crates/sparq-e2ee-ng-broker` and the client of §6 and §8.5 in `crates/sparq-e2ee-sync`.
None of it has been externally reviewed (`sq-qhy4`).
**Date:** 2026-07-11.
**Program:** `sq-tag1q`. This is a complementary design to the client-only survey in
[`e2ee-queryable-options.md`](./e2ee-queryable-options.md), not a claim about shipped
sparq or NextGraph compatibility.

> **Reconciled 2026-07-26 (sq-1vbdy).** The "NG profile" below is **not a rival profile**:
> it is the **v0 wire binding** of the canonical **Profile BR** framed in
> [`e2ee-queryable-nextgraph-variant-2026-07.md`](./e2ee-queryable-nextgraph-variant-2026-07.md).
> §4, §5, §6 and §8 are canonical as that binding, except that
> [`e2ee-sparql.typ`](../site/specs/e2ee-sparql.typ) is now the specification of the records in
> §8.2 and §8.3. §8.3's first CRDT token, `"or-set-quads-v0"`, was
> **superseded** by the frozen `sparq-crdt-delta/1` format of
> [`sparql-crdt-gpt56-2026-07.md`](./sparql-crdt-gpt56-2026-07.md) / `site/specs/sparql-crdt.typ`
> — the E2EE layer defines no CRDT of its own. See the contradiction ledger and the
> one-CRDT binding contract in
> [`e2ee-program-reconciliation-2026-07.md`](./e2ee-program-reconciliation-2026-07.md).
>
> **Honesty and audit boundary.** Every confidentiality, integrity, authorization,
> revocation, and convergence property below is **designed/intended**, not proven.
> The construction has not received an external cryptographic review. Production use
> remains gated by **sq-qhy4**. In particular, this record does not call an encrypted
> broker “zero knowledge,” does not claim cryptographic soundness, and does not turn
> local SPARQL into ciphertext-side query evaluation. The rigorous comparison belongs
> in [`e2ee-queryable-nextgraph-variant-2026-07.md`](./e2ee-queryable-nextgraph-variant-2026-07.md),
> owned by the independent privacy reviewer; this record only identifies the protocol's
> disclosure boundary. (That record is the privacy/threat-model authority this section
> defers to; the placeholder filename originally written here was never authored —
> corrected 2026-07-26, sq-1vbdy.)

## 1. Decision

Define an optional **NG profile** in which an RDF dataset is a local-first repository:
branches contain a causally ordered DAG of encrypted commits; commits carry RDF CRDT
operations and are chunked into encrypted, content-addressed blocks; an always-on broker
stores, synchronizes, and routes those opaque blocks by overlay and topic. A holder of a
branch read capability synchronizes blocks, decrypts and validates them locally,
materializes an RDF snapshot into a local sparq store, and runs ordinary SPARQL there.

The decisive property is placement: the broker participates in synchronization but
never receives a SPARQL request. **Querying remains local.** The profile is therefore a
repository-and-sync protocol, not searchable encryption and not server-side SPARQL over
ciphertext.

This follows NextGraph's architectural shape, not its wire compatibility. NextGraph
describes repositories containing branches and commit DAGs, encrypted blocks, one
pub/sub topic per branch, brokers, and edge verifiers that decrypt and materialize
state ([architecture](https://docs.nextgraph.org/en/architecture/),
[sync protocol](https://docs.nextgraph.org/en/protocol/),
[verifier](https://docs.nextgraph.org/en/verifier/)). Its published specifications are
explicitly work in progress ([specification status](https://docs.nextgraph.org/en/specs/));
the normative draft in §8 is consequently sparq's own versioned profile.

## 2. What is borrowed, and what is not

NextGraph is the design precedent for five choices:

1. A local-first repository has branches whose commits form a causal DAG; CRDT updates
   are replayed to a materialized state ([CRDT framework](https://docs.nextgraph.org/en/framework/crdts/),
   [repository format](https://docs.nextgraph.org/en/specs/format-repo/)).
2. Immutable encrypted blocks are the storage/transport unit, and objects are chunked
   into Merkle trees ([sync protocol](https://docs.nextgraph.org/en/protocol/),
   [repository format](https://docs.nextgraph.org/en/specs/format-repo/)).
3. Branch topics carry encrypted commit events through a two-tier broker/pub-sub network;
   trusted edge verifiers decrypt and apply them ([network](https://docs.nextgraph.org/en/network/)).
4. Possession of key material acts as a capability: a read capability unlocks branch
   objects, while publishing requires distinct authority ([encryption](https://docs.nextgraph.org/en/encryption/)).
5. Inner/outer overlays scope collaboration and sharing ([network](https://docs.nextgraph.org/en/network/)).

The reference implementation is
[`nextgraph-rs`](https://github.com/nextgraph-org/nextgraph-rs) (canonical upstream:
[`git.nextgraph.org`](https://git.nextgraph.org/NextGraph/nextgraph-rs)). It exposes
concrete client operations including topic subscription/sync, block existence/get/put,
commit retrieval, repository pinning, and event publication; the documentation lists
the same operations ([client protocol](https://docs.nextgraph.org/en/specs/protocol-client/)).

This profile deliberately does **not** copy NextGraph's BARE encoding, DID method,
transport, exact key derivation, convergent-encryption construction, signing/quorum
model, or wire enums. NextGraph documents keyed convergent block encryption and visible
Merkle child identifiers ([repository format](https://docs.nextgraph.org/en/specs/format-repo/));
copying those details without a profile-specific analysis could introduce confirmation,
equality, and graph-shape leakage. NG v0 instead uses randomized AEAD and stable random
block identifiers. Deduplication is intentionally sacrificed pending `sq-qhy4` review.

## 3. Complement to PR #1948, not a rename

The existing Profile CS in PR #1948 stores an AEAD-encrypted RDF resource or bundle on
an ordinary authenticated blob server. A client fetches, decrypts, parses, indexes, and
runs full SPARQL. It proposes generic per-resource DEKs wrapped to recipients; WAC/ACP
may authorize ciphertext CRUD; the server is otherwise unchanged. That remains the
smallest interoperable baseline and is preferable when collaboration/sync history is
unnecessary.

NG diverges in concrete ways:

| Concern | PR #1948 Profile CS | This NG variant |
|---|---|---|
| Stored unit | resource/bundle ciphertext | encrypted commit/block DAG |
| State | encrypted snapshot | local CRDT materialization at a causal frontier |
| Sharing authority | recipient-wrapped DEK, naturally WebID-associated | key-bearing repo/branch read, write, and admin capabilities |
| Server | unchanged blob holder | protocol broker: pin, have/want sync, pub/sub, head announcements |
| Collaboration | manifests/deltas/CRDT deferred | branch/commit/CRDT semantics are the profile |
| Isolation | server resource/container boundary | overlay plus branch topic |
| Freshness | fetched resource versions | declared materialized frontier/heads |
| Revocation | rewrap/re-encrypt policy | epoch change, new topic and future-write/read keys |
| Leakage | blob names/access/size/timing | additional overlay/topic, subscription, DAG/sync and publisher metadata |

Both profiles preserve the same honest limit: no general SPARQL evaluation occurs over
ciphertext at the server. NG improves offline collaboration, incremental replication,
and causal freshness; it expands metadata visible to the broker and adds substantial
key, merge, and protocol complexity.

## 4. Repository and capability model

### 4.1 Repository objects

- `RepoId`: random 256-bit public identifier for one repository.
- `BranchId`: random 256-bit stable identifier; a repository has a root branch and one
  or more data branches. Identifiers are not RDF IRIs unless explicitly mapped locally.
- `Epoch`: monotonically increasing unsigned integer for membership/key rotation.
- `TopicId`: epoch-specific random public routing identifier for one branch.
- `CommitId`: hash of the canonical encrypted commit-envelope bytes.
- `BlockId`: random 256-bit identifier authenticated inside its encrypted parent; it is
  not derived from plaintext or ciphertext in v0.
- `Frontier`: a set of causally maximal commit IDs.

Each commit names parents, branch, epoch, author key ID, logical clock, operation object,
and optional snapshot object. Its plaintext RDF payload is a canonical sequence of
CRDT operations. The initial profile uses an observed-remove quad set: add operations
carry unique dots; removes identify observed dots; merge is set union; deterministic
materialization retains live dots. A later CRDT kind requires a new media/profile value.

### 4.2 Keys and capabilities

The following is a **sparq variant**, not a claim that NextGraph flattens its authority
this way:

- A branch **read capability** contains `RepoId`, `BranchId`, `Epoch`, `TopicId`, a
  branch read secret `K_read`, broker locators, and constraints. It permits intended
  decryption of blocks for that branch/epoch and subscription to its topic. One scoped to
  several branches carries a topic and a distinct `K_read` for each of them.
- A branch **write capability** contains the read capability plus a private publishing
  key `sk_publish`. The broker registers the corresponding `pk_publish` for the topic;
  commits additionally carry an author signature. Possession is intended to permit
  publication, not administration.
- A repository **admin capability** contains a distinct `sk_admin`, the key that signs its
  own grant, plus repository metadata authority. It permits intended creation/rotation of
  branches, publisher-set changes, and signed epoch-transition commits. It does not reuse
  `K_read` or `sk_publish`.

Capabilities are bearer secrets. They MUST be transferred inside a separately protected
channel or recipient wrapping envelope; they MUST NOT appear in RDF, broker requests,
logs, URLs, or topic messages. A capability has a canonical CBOR representation and a
`cap_id` for local lookup: SHA-256 over the canonical public grant without its signature,
which includes the random capability nonce (§8.2). The secret-bearing serialization is never
used as an identifier.

The admin signature covers which read secret belongs to each branch and epoch, through a
digest of the secret. A recipient MUST NOT use a capability, or a read secret delivered for a
new epoch, before it has checked it against the signature of the admin it expects
(§8.2, §8.3).

Delegation creates a new capability wrapper with constraints no broader than its parent:
branch set, operations (`read`, `publish`, `admin`), `not_before`, `not_after`, and an
optional maximum epoch. The parent must itself be signed by the admin that signs the child.
The admin signature authenticates the public grant. Cryptographic
key possession remains necessary; the signed grant alone is not a decryption key. A
capability delegated to fewer branches or operations MUST NOT contain the secrets of what it
dropped.

Revocation cannot erase plaintext or keys already obtained. An epoch transition creates
a fresh topic, `K_read`, and publisher key set, distributes new capabilities only to
remaining members, and encrypts all future commits under the new epoch. Historical
access is explicit: `forward-only` leaves old epochs readable to former members;
`history-rekeyed` requires a new encrypted snapshot and garbage-collection policy. The
broker can stop accepting the removed publisher after it observes an admin-authorized
transition, but that is an intended online enforcement layer, not retrospective secrecy.

## 5. Broker boundary: exact disclosure ledger

The broker is not trusted with RDF or query confidentiality, but it is trusted for
availability only to the degree configured. It can omit, delay, replay, reorder, or
equivocate about blocks. Clients therefore validate envelopes, signatures, parent
closure, epochs, and CRDT rules locally.

### The broker sees

- transport facts: client IP/network endpoint, connection and account identity or
  pseudonymous peer public key, broker authentication outcome, session duration;
- membership/contact patterns; topic IDs, subscriptions, publisher registrations, which peer
  publishes to or fetches from which topic, and which topic replaces which at an epoch advance;
- message types, timing, ordering, sequence/cursor values, retry behavior, and sizes;
- ciphertext envelope bytes, opaque block IDs, requested/present/missing block-ID sets,
  pin/unpin state, retention state, and storage volume. The key commitment in an envelope
  (§8.3) looks random and is different for every block ID, so it does not show which blocks
  share a read secret; for two different envelopes with the same object ID, block ID and chunk
  index it shows whether they have the same key;
- commit/event IDs, their root block IDs and declared topic/epoch. v0 has one header mode,
  `opaque-header`: parents are inside ciphertext, and only event order and opaque IDs remain
  visible. A clear-header mode would also reveal the commit DAG; and
- admin and publisher public keys and the signatures needed for broker admission. The admin
  key is the same for every branch and epoch, so it is a stable pseudonym of the repository:
  the broker can group all topics of a repository by it. A reused publisher key does the same.

These observations permit traffic correlation and inference about activity, membership,
co-access, update rate, and approximate object size. Padding/batching can reduce but does not eliminate this metadata.

### Hidden from a conforming broker by design

- RDF terms, quads, graph names, CRDT operations, plaintext commits/snapshots, MIME and
  semantic document types;
- the values of `RepoId` and `BranchId`. That topics belong to one repository is **not**
  hidden, see above;
- `K_read`, private publisher/admin keys, capability secret fields, block AEAD keys and
  recipient wrapping keys;
- SPARQL query text/algebra, local indexes/plans, intermediate bindings, answers, and
  which locally materialized graphs contributed to an answer;
- the plaintext materialized repository and local sparq store; and
- encrypted parent/child relationships.

The broker necessarily learns that a peer fetched some blocks. It does not learn whether
those blocks were fetched for a SPARQL query, background replication, or UI rendering.
NG MUST NOT be described as hiding access patterns, membership, volume, or timing.

## 6. Sync, materialize, query

1. **Open.** The local verifier imports a read/write/admin capability from protected
   client storage, connects to a listed broker, authenticates transport, and sends
   `OpenRepo` with only the topic and epoch, plus an admission grant if it will write.
2. **Subscribe.** It sends `TopicSub(topic_id, cursor?)`. It then sends `TopicSyncReq`,
   without a cursor for an initial clone and with the last one for an incremental clone. The
   request says nothing about which commits the client holds.
3. **Have/want.** The broker returns announcements and opaque block IDs after the cursor;
   the client asks for those it lacks. It uses `BlocksExist`, `BlocksGet`, and, for publication, `BlocksPut`. Every received
   block is size-checked, AEAD-opened locally, and linked to the expected object.
4. **Validate/replay.** The verifier decrypts commit envelopes, checks branch/epoch,
   author/admin signatures, causal parents and CRDT validity, topologically replays new
   commits, and records the accepted frontier. Failure is fail-closed for that commit;
   it does not poison already accepted state.
5. **Materialize.** Live OR-set quads are streamed into a fresh local `sparq_core::Graph`
   or wasm `Store`. An implementation may incrementally update a private local store,
   but the normative result is the deterministic dataset at the accepted frontier.
6. **Query.** The application passes SPARQL directly to local `sparq-engine` or
   `@sparq-org/sparq`. No query protocol message is defined. Results remain local unless
   the application explicitly exports them.
7. **Edit/publish.** Local edits become CRDT operations, then a signed commit. The client
   encrypts/chunks it, uploads absent blocks, and sends `PublishEvent`. The broker checks
   topic and publisher admission without decrypting the commit and fans out the event.

A query result MUST be labeled with `(repo_id, branch_id, epoch, frontier)`. “Current”
means current at that locally accepted frontier, never globally latest. Offline queries
are valid at the last accepted frontier.

## 7. sparq architecture

Implement this only as an opt-in capability crate, provisionally `sparq-e2ee-ng`, with
default features off. It depends on `sparq-core` for graph ingestion and may offer
adapters for native `sparq-engine` and `sparq-wasm`; neither core crate depends on it.

Suggested internal modules are `capability`, `envelope`, `repo`, `crdt`, `sync`,
`broker_protocol`, and `materialize`. Crypto dependencies stay behind the capability
crate. A separate opt-in broker binary/crate stores opaque blocks and topics; it MUST
not link the query engine. The lean wasm bundle remains unchanged unless its own
`e2ee-ng` feature is selected. Public APIs will require same-change updates to the
matching usage skills.

The crate boundary matters: encryption and networking must not enter `sparq-core`,
`sparq-engine`, or `sparq-substrate`; local materialization uses their existing public
ingestion surfaces. The crate now exists as `crates/sparq-e2ee-ng`, outside the default
members, and the client that joins it to the engine as `crates/sparq-e2ee-sync`, on which
nothing depends. They implement the parts named in the status line above. That the code exists
is not evidence that it has the security properties designed here: those remain unproven and
unaudited.

## 8. Embedded draft specification (not published)

**Namespace target:** the eventual vocabulary is intended for the **jeswr / w3id**
namespace. This record does not allocate or publish any term there. Examples use the
non-dereferenceable placeholder `urn:jeswr:w3id:e2ee-ng:draft:2026-07#` (`eng:`).

### 8.1 Conformance and encoding

The profile identifier is `urn:jeswr:w3id:e2ee-ng:draft:2026-07`. Protocol structures
MUST use deterministic CBOR (RFC 8949 core deterministic encoding). Integers are
unsigned unless stated; byte strings have the exact lengths below. Unknown mandatory
fields cause rejection; extension keys are negative integers and are ignored unless a
negotiated extension says otherwise. A decoder compares the full 64-bit value of each declared
length and count with its limit, so the outcome does not depend on the platform's
integer width. Maximum message sizes are deployment limits advertised by `HelloAck`, never
assumed from NextGraph's limits. The limits on commits and operations are not: they decide
which commits count and what they change, so they are fixed (§8.3).

Implementations MUST provide algorithm agility. v0 suite names are placeholders pending
external review: `AEAD-256`, `KDF-256`, `SIG-256`, and `WRAP-256`. A deployment MUST bind
one reviewed concrete suite identifier into every capability, commit, and session. It
MUST NOT silently substitute algorithms.

### 8.2 Capability wire object

```cbor-diag
{
  1: 0,                         / version /
  2: h'<32-byte repo id>',
  3: h'<32-byte branch id>',
  4: uint,                      / epoch /
  5: h'<32-byte topic id>',
  6: ["read", "publish"],       / authority; admin distinct /
  7: {1: uint, 2: uint},        / not-before, not-after /
  8: ["wss://broker.example"],
  9: "suite-id",
  10: h'<32-byte read secret>', / secret: omit from public grant /
  11: h'<publisher private key>', / optional; never sent to broker /
  12: h'<admin private key>',   / optional; never combined with 11 /
  13: h'<32-byte random capability nonce>',
  14: h'<admin signature over public grant>',
  15: h'<publisher public key>',        / optional; with "publish" only /
  16: h'<32-byte parent cap_id>',       / optional; delegated grant /
  17: uint,                             / optional; last usable epoch /
  18: [{1: h'<branch id>', 2: h'<topic id>'}, ...],     / optional; more branches /
  19: [{1: h'<branch id>', 2: h'<read secret>'}, ...],  / secret; one per entry of 18 /
  20: [h'<32-byte read-secret digest>', ...]            / with "read" only; one per branch /
}
```

**Public and secret fields.** The public grant is fields 1–9, 13 and 14, plus 15–18 and 20
when they apply. "Public" means that it contains no secret: it is for members only, and is
never sent to a broker, because it names the repository and branches and, in field 20,
values that stay the same wherever they appear. Fields 10, 11, 12 and 19 are secret: they
MUST be recipient-wrapped or transferred by an out-of-band protected channel, and a decoder
of a public grant MUST reject them. A broker receives the separate admission grant of §8.4.

**What is signed.** The admin signature (14) covers, and `cap_id` is the SHA-256 of, the
canonical encoding of the map holding exactly the public fields other than 14 that are
present. Fields 15–18 and 20 are therefore authenticated and part of the grant's identity; the
secret fields are in neither. An extension (negative) key is ignored on decode and is not
authenticated.

**Canonicality.** Ignored extension keys aside, one logical grant has one encoding, or
`cap_id` would not be a function of the grant. A decoder rejects any other form instead of
normalizing it.

- Field 6 is in the order `read`, `publish`, `admin`, without repeats.
- Field 7 has `not_before <= not_after`.
- Field 15 is present exactly when field 6 contains `publish`.
- A delegated grant carries field 16, its parent's `cap_id`; a root grant omits it.
- Field 17, when present, is not less than field 4; when absent the grant has no epoch
  ceiling. It bounds how long the grant may be exercised and does not change the epoch of
  the topics and secrets.
- Field 18 is **omitted, never empty**, for a grant scoped to one branch. The whole branch
  set (field 3 followed by the branches of field 18) is strictly ascending by branch ID, so
  field 3 is always the lowest, and no two branches share a topic.
- Field 19 is likewise omitted, never empty, and its branch IDs are strictly ascending.
- Field 20 is present exactly when field 6 contains `read`, and is otherwise omitted, never
  empty. It has one digest per branch of the branch set, in the order of that set.

**Read-secret digest.** Field 20 says which read secret each branch has in the epoch of
field 4. For a read secret `K_read`,

```text
digest = HKDF-SHA-256(IKM = K_read, salt = label, info, L = 32)
label  = "urn:jeswr:w3id:e2ee-ng:draft:2026-07 read-secret-digest v0"   (ASCII)
info   = u16(32) || repo_id || u16(32) || branch_id || u16(8) || u64(epoch)
```

with all integers big-endian. The label separates it from every key derived from `K_read`.
Whoever has the digest can test a guess of the secret, so `K_read` MUST be 32 uniformly random
bytes.

**Secrets match authority.** A full capability is valid only if:

- field 10, the read secret of the branch in field 3, is present exactly when field 6
  contains `read`;
- field 19 then holds a read secret for exactly the branches of field 18, and is absent when
  there is no field 18 or no `read` authority. A read capability thus has a secret for every
  branch it grants and for no other;
- no two branches have the same read secret. Otherwise a delegate narrowed to one of them
  could still read the other;
- field 11 is present exactly when field 6 contains `publish`, and is the private key of
  field 15; and
- field 12 is present exactly when field 6 contains `admin`; 11 and 12 never occur together;
  and
- the digest of every read secret, computed with fields 2 and 4 and its own branch, is the one
  in field 20.

All read secrets are for the epoch in field 4. A single-branch capability has neither field
18 nor 19.

**What a recipient checks.** The recipient needs the admin's verification key from somewhere
other than the capability. Before it uses any field, it MUST check that the capability is
canonical and valid as above, that field 14 is present and verifies under that key, and that
field 12, when present, is that admin's own private key. It rejects the whole capability if
any check fails. Every secret in an accepted capability is then covered by the signature:
read secrets through field 20, the publisher key through field 15. So an admin's signature
never delivers another admin's key. The recipient separately checks that the repository is
the one it expects and that the current time and epoch are within fields 4, 7 and 17.

It MUST use a read secret only for the epoch in field 4, also when field 17 is absent or later:
fields 4 and 17 say when the grant may be exercised, not which epochs its secrets open. Each
later epoch has its own read secret, which the recipient checks against that epoch's transition
record (§8.3).

**Recipient wrapping.** A capability travels in this structure, sealed for one X25519 key:

```cbor-diag
{
  1: 0,
  2: h'<32-byte ephemeral public key>',
  3: h'<nonce>',
  4: h'<ciphertext-and-tag>',
  5: h'<32-byte key commitment>'
}
```

The wrap key and field 5 are both derived with HKDF-SHA-256 from the X25519 shared secret, with
the recipient's and the ephemeral public key as `info` (each preceded by its length as a
big-endian `u16`) and the salts
`urn:jeswr:w3id:e2ee-ng:draft:2026-07 recipient-wrap v0` and
`urn:jeswr:w3id:e2ee-ng:draft:2026-07 recipient-wrap-commitment v0`. The recipient compares field
5 before it decrypts, as for a block (§8.3). The associated data is the fixed label
`urn:jeswr:w3id:e2ee-ng:draft:2026-07 capability-wrap v0`. The ephemeral key is new for every
wrapping, so field 5 is too, and it does not identify the recipient.

### 8.3 Encrypted block and commit envelope

```cbor-diag
/ BlockEnvelopeV0; canonical bytes are authenticated as a whole /
{
  1: 0,
  2: h'<32-byte random block id>',
  3: h'<32-byte random object id>',
  4: uint, 5: uint,             / chunk index, chunk count /
  6: "suite-id",
  7: h'<nonce>',
  8: h'<ciphertext-and-tag>',
  9: uint,                      / padded plaintext length class /
  10: h'<32-byte key commitment>'
}
```

The client derives a per-object key from `K_read`, repo, branch, epoch, and random object ID
using the selected KDF; derives a domain-separated per-block key; chooses a fresh nonce as
required by the suite; and AEAD-seals padded block plaintext. Associated data binds version,
suite, repo/branch/epoch (inside the opaque header), object ID, block ID, chunk position,
object kind, padding class, and the key commitment. A block ID MUST be random in v0 and MUST
NOT be a plaintext hash. Brokers MAY integrity-check transport hashes outside the envelope,
but those hashes are not semantic identities.

**Key commitment.** An envelope opens under exactly one read secret. This follows the generic
composition of Albertini et al., "How to Abuse and Fix Authenticated Encryption Without Key
Commitment" (USENIX Security 2022): from one input key, derive an encryption key and a
commitment with two separate functions, and send the commitment with the ciphertext. As in the
committing suites of the AWS Encryption SDK, both functions are HKDF and differ in a label:

```text
scope      = u16(32) || repo_id || u16(32) || branch_id || u16(8) || u64(epoch)
             || u16(32) || object_id
context    = u16(32) || block_id || u16(8) || u64(chunk_index)
object_key = HKDF-SHA-256(IKM = K_read,     salt = L("object-key"),           info = scope)
block_key  = HKDF-SHA-256(IKM = object_key, salt = L("block-key"),            info = context)
commitment = HKDF-SHA-256(IKM = object_key, salt = L("block-key-commitment"), info = context)
L(name)    = "urn:jeswr:w3id:e2ee-ng:draft:2026-07 " || name || " v0"         (ASCII)
```

with all integers big-endian and all outputs 32 bytes. A reader derives the commitment from
its own read secret and compares it with field 10, in constant time, **before** it decrypts;
a mismatch is reported like any other wrong key. The block digest and `CommitId` cover field
10, and so does the associated data. A second `(K_read, repo, branch, epoch)` for the same
envelope would need a SHA-256 collision, so 32 bytes give about 128 bits of security. The
object kind is bound by the associated data and not by the commitment; under one key an
envelope has one plaintext whatever the kind.

Everything else that is encrypted under a read secret is made of such blocks: commits, with the
epoch-transition record they carry, operations, snapshots, and the nodes that link a chunked
object.

The decrypted root object is:

```cbor-diag
{
  1: 0, 2: h'<repo id>', 3: h'<branch id>', 4: uint,
  5: [h'<parent commit id>', ...],
  6: h'<author public-key id>', 7: uint, / logical clock /
  8: "sparq-crdt-delta/1",      / or the token of an epoch transition /
  9: [h'<operation-object root>'],  / empty for a merge /
  10: h'<snapshot root>' / optional /,
  11: h'<author signature over fields 1..10>'
}
```

`CommitId = SHA-256(canonical encrypted root envelope)`. The author's signature binds the
plaintext fields 1 to 10, and so not the commit's own root block. Implementations reject nonce
reuse, duplicate `(object, chunk)` positions, a chunk index not below the chunk count, a key
commitment that is not the reader's, wrong associated data, invalid signatures, unknown epochs, or
missing causal parents after repair.

An epoch-transition commit additionally carries this record, for members only:

```cbor-diag
{
  1: 0, 2: h'<repo id>', 3: h'<branch id>',
  4: uint, 5: uint,             / old epoch, new epoch /
  6: h'<old topic id>', 7: h'<new topic id>',
  8: [h'<publisher public key>', ...],          / the whole new set /
  9: "forward-only",            / or "history-rekeyed" /
  10: h'<admin signature over fields 1..9 and 11>',
  11: h'<32-byte read-secret digest>'
}
```

The new epoch is greater than the old one. Field 11 is the digest of §8.2 for the branch's
new read secret, with the repository, the branch and the **new** epoch. The secret itself is
not in the record. The admin MUST compute field 11 from the secret it will distribute and
check it before signing: members refuse any other secret. A member that receives it MUST
check the record's admin signature and this digest before using it.

**Which commits count, and what they change.** `sparq_e2ee_ng::repo` (#2685) decides this, and
all replicas must decide it alike. So there is one list of the rules, and it is not here:
**Annex A of [`e2ee-sparql.typ`](../site/specs/e2ee-sparql.typ)**, with `BR-5`, `BR-6` and `ED-1`
to `ED-8` of the same document. It has every size limit, the checks on objects and signatures, the
clock rule, the content tokens and the digest that decides between competing transitions. This
record only keeps the reasons:

- **An operation that cannot be read does not invalidate its commit.** The commit counts and
  changes nothing, so a publisher cannot cut off the commits others built on top. An unreadable
  transition record does invalidate its commit, because nothing else defines the new epoch.
- **A transition closes the old epoch at its parents.** A removed publisher's key is then useless
  for new history. Of competing transitions the smallest digest of the signed fields wins. This
  needs no clock and no relay.
- **A commit is read under the secret that the admin signed for its epoch.** Anyone who can read
  a commit can seal its commit object again, under any secret, which gives a new `CommitId`. So a
  copy under another secret is rejected for its own id only.
- **A commit names at most one operation object.** The limits on one object then bound what a
  reader has to fetch, decrypt and hold for a commit, and it can refuse others before it fetches
  anything.
- **A snapshot lists the transition that closed each earlier epoch.** A replica that deleted the
  commits before its snapshot can then still tell whether a transition that arrives late wins, and
  that it has to start again. The list has a digest of each topic and not the topic, so a newcomer
  does not learn topics it has no grant for.
- **The checks on an object are a closed list.** Whether an object can be read decides what its
  commit changes. If one receiver refused an odd padding class that another accepts, their
  datasets would differ for good, and nothing would report it.
- **The limits in the list are part of the format**, for the same reason. Any other limit is local
  and means "not processed yet".
- **The signature check is exact**, because RFC 8032 leaves open which unusual signatures are
  valid. The golden vectors have two that must be refused.

### 8.4 Client/broker messages

Implemented by the `broker_protocol` module of `sparq-e2ee-ng` and, on the broker side, by
`sparq-e2ee-ng-broker`. Golden vectors fix the encoding.

**Frames.** Each message is one deterministic CBOR map `{1: version, 2: request_id, 3: kind,
4: body}` with version `0`. A response echoes `request_id` and is either a result or
`Error{code}`; a code has no accompanying text. `request_id` `0` marks what the broker sends
unasked (`Event`, `TopicRetired`) and errors for frames whose ID cannot be read. On a byte
stream, a 4-byte big-endian length precedes each frame. The broker checks it against the limit
in force before it buffers the frame. The transport supplies confidentiality; the messages do not.

**Requests.**

- `Hello{versions, suites, header_modes}` / `HelloAck{limits, challenge, unpinned_ttl,
  max_topic_bytes}` comes first. v0 defines the header mode `opaque-header`.
- `OpenRepo{topic_id, epoch, auth?}` opens a topic for the connection; despite its name it
  MUST NOT carry stable repo/branch IDs. Without `auth` it is for reading: knowing a random
  topic ID is the permission to read its ciphertext. With `auth` it admits a publisher or the
  admin, and creates an unknown topic.
- `PinRepo{topic_id, pinned}` and `RepoPinStatus{topic_id}` manage opaque retention.
- `TopicSub{topic_id, after?}` subscribes from a cursor; `TopicUnsub{topic_id}` closes the
  topic for the connection.
- `TopicSyncReq{topic_id, after?}` / `SyncResp{events[], block_ids[], cursor, more,
  retired_by?}` pages through what was announced and uploaded, in arrival order.
- `BlocksExist{topic_id, ids[]}` returns one boolean per ID;
  `BlocksGet{topic_id, ids[]}` returns envelopes, `missing` IDs and IDs `deferred` because the
  frame was full; `BlocksPut{topic_id, envelopes[]}` stores all of them or none.
- `CommitGet{topic_id, commit_ids[]}` resolves stored blocks by digest: the root blocks of
  commits, and those of the operation and snapshot objects a commit names. A client needs it
  when it has a commit but not the block ID of such a root. It tells the broker which blocks
  are object roots.
- `PublishEvent{topic_id, epoch, commit_id, root_block_id, publisher_key, signature}`
  announces an uploaded commit; `Event{announcement, cursor}` is its fan-out form, with the
  publisher's signature.
- `EpochAdvance{old_topic, old_epoch, new_topic, new_epoch, transition_commit_id,
  release_old, signature}` retires the old topic. New capabilities travel outside this API.

**Cursors.** A cursor is `{log ID, sequence number}`. The log ID is random and drawn again
whenever the broker loads a topic. With a cursor of another log, the broker starts from the
beginning, so a cursor never skips data after a restart or rollback. A client bounds how much
it fetches, since a broker can invent pages and block IDs without end.

**Admission.** `auth` holds an admission grant and a proof. The grant is signed by the
repository admin and contains topic, epoch, suite, admin key, optional publisher key and
validity window. It is a separate statement because the public grant of §8.2 and the epoch
transition of §8.3 name repository and branch; neither is ever sent to a broker in clear. The
proof is a signature with the publisher key, or with the admin key if the grant names no
publisher, over the `HelloAck` challenge, topic and epoch. It cannot be replayed on another
connection, but it is not bound to the transport channel. The permission ends when the topic is
forgotten, also on an open connection. A broker MAY restrict which admin keys it accepts. Each
signature covers a label for its purpose, so one kind of statement cannot stand in for another.

**Who administers a topic.** The first admin of a topic stays its admin for as long as the
broker remembers the topic. A broker MUST NOT forget a topic that was ever pinned or is retired,
even when its blocks have expired. It MAY forget any other topic whose blocks have expired.
Whoever next opens that topic with a grant becomes its admin, and everyone who ever learned the
topic ID can do so. Owners SHOULD therefore pin a topic when they create it.

**Announcements.** If two admitted publishers announce the same commit, the first
announcement stands and both get its position. Subscribers see the first publisher's key, so the
author of a commit is whoever signed the commit.

**Epoch advance.** The admin of the old topic signs it. The old topic becomes read-only and
its subscribers receive `TopicRetired{topic_id, transition_commit_id}`. The broker MUST NOT
tell them the new topic, since a removed member may be among them; members get it with their new
capability. `TopicRetired` is the broker's unsigned word: a client stops publishing, but MUST
verify the transition commit before it acts on a new epoch. That commit is uploaded to the new
topic, so a client can fetch and verify it only with its new capability. The broker does not check
that it was uploaded. The broker does tell anyone who opens the old topic that it is retired. It
learns no publisher set from the advance: each publisher presents its own grant. If the old topic
is pinned at that moment, the new one is pinned too; a pin removed earlier does not carry over, and
the new topic then counts as never pinned. `release_old` unpins the old one, for `history-rekeyed`; otherwise it keeps
its pin, for `forward-only`. After that only an admin can change it. The old topic must be known
to the broker: the admin of an expired one opens it first, or a removed publisher's old grant
could bring it back.

The broker MUST authenticate publisher admission and apply a grant's validity window to every
write, not only on opening. It MUST enforce negotiated sizes and rate limits, store exact
envelope bytes, refuse different bytes under a stored block ID, verify that a commit ID is the
hash of its root block, and give repeated requests the same result. It MUST NOT request a read
secret. It MAY garbage-collect blocks of unpinned topics under the advertised retention policy;
it cannot tell which blocks are unreachable. It MUST NOT claim completeness: clients detect
missing causal closure. Its log MUST NOT contain topic, key, block or commit identifiers.

**Left out of v0**, compared with earlier drafts of this section: overlay and peer IDs, since
no message is routed between brokers and they only identify clients; Bloom filters and
known/target heads, since cursors page the same data without telling the broker what a client
holds; a clear header mode; and negotiation of padding classes, which §8.3 fixes.

### 8.5 Sync API exposed to applications

Implemented by `crates/sparq-e2ee-sync`. One `Client` is one member's replica of one branch:

```text
open(store, branch, access, settings) -> Client     import(access)
sync(connection, now) -> SyncReport
query(sparql, budget) -> Answer { result, at: FrontierLabel, gaps }
edit(insert, delete) -> CommitId                    update(sparql, budget) -> CommitId
lost_writes() -> [LostWrite]                        reissue_lost() / discard_lost()
begin_epoch(access, publishers, HistoryPolicy) -> CommitId
```

`sync` verifies commits before it stores or replays them, repairs parent closure, publishes
what the broker lacks, and returns the accepted, superseded and rejected commit IDs and what is
known to be missing. The dataset MUST be the same for the same valid commit closure. `query` MUST
be purely local and MUST NOT contact a broker or any other endpoint implicitly: `query` and
`update` refuse `SERVICE` and `LOAD` on the parsed request, whatever the engine was built with.
Applications choose whether to call `sync` first; the result label makes that choice observable. An edit is durable
before it is published, and an edit that a transition did not count is made again only when
the application asks for it.

The client keeps sealed commits, never read secrets or private keys: the application passes its
capabilities each time it opens a replica. It gets each one from
`unwrap_capability(recipient_key, wrapped, expected_admin, limits)`.

### 8.6 RDF vocabulary sketch

The future jeswr/w3id vocabulary needs terms corresponding to `eng:Repository`,
`eng:Branch`, `eng:epoch`, `eng:frontier`, `eng:profile`, `eng:crdtKind`, and
`eng:historyPolicy`. Secret capability or key bytes MUST NOT have RDF serialization
terms. RDF metadata is emitted only into the local materialized administrative graph,
which is excluded from application queries unless explicitly included.

## 9. Threat-model handoff and open design gates

The separate privacy/threat-model record should compare Profile CS and NG under broker
compromise, malicious clients, collusion, traffic observation, rollback/equivocation,
capability theft, revocation, device compromise, and convergent-versus-randomized block
encryption. This record's input to that review is the exact ledger in §5.

Before implementation can be called production-ready, `sq-qhy4` must cover at least:
algorithm suite selection; domain separation and nonce lifecycle; capability wrapping
and delegation; publisher/admin separation; epoch transition and rollback resistance;
padding policy; malicious block/commit parsing; broker equivocation; metadata claims;
and test vectors. Until then, all properties remain intended design properties.

## 10. Consequences

The variant gives sparq a concrete local-first collaboration profile: offline edits,
incremental encrypted synchronization, causal result labels, and local full-SPARQL
evaluation using the existing engine. It also adds a broker protocol, CRDT semantics,
capability lifecycle, replay validation, and more observable metadata than Profile CS.
Operators and specs must present that trade honestly. Profile CS remains mandatory as
the simpler baseline; NG is opt-in and complementary.
