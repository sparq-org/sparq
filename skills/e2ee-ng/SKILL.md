---
name: e2ee-ng
description: Build the low-level primitives of the NextGraph-style E2EE-queryable profile for sparq with the opt-in sparq-e2ee-ng crate — deterministic capability encoding with strict read/publish/admin separation, recipient-wrapped secrets (X25519 sealed-box), randomized padded block/commit envelopes (XChaCha20-Poly1305) under a domain-separated HKDF-SHA-256 key schedule, an object chunker that splits a large object into Merkle-linked multi-block sets, Ed25519 author/publisher/admin signatures, signed epoch transitions (the revocation mechanism), a fail-closed deterministic-CBOR codec with explicit parser limits, and golden test vectors. Use when constructing/parsing capabilities, sealing/opening encrypted blocks or chunked multi-block objects, minting commit ids, authoring epoch transitions, or admitting, replaying and snapshotting the signed commits of a branch for the E2EE-NG profile. RESEARCH-GRADE, NOT externally audited — every confidentiality/integrity/authorization/revocation property is designed/intended, not proven; production use is gated by sq-qhy4. Also covers the client/broker protocol (broker_protocol module) and the opaque broker crate sparq-e2ee-ng-broker with its daemon sparq-e2ee-ng-brokerd. Also covers the client crate sparq-e2ee-sync, which syncs a replica through an untrusted broker or a Solid pod, edits it with SPARQL Update and queries it, its JavaScript package for browsers, packages/e2ee-sync, and sparq-e2ee-queryd, a server that members invite as a reader so that it answers SPARQL over HTTP. It does NOT make SPARQL run over ciphertext (only members, who can decrypt, can query).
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
> over decrypted, materialized state. It has the primitives, the client/broker
> protocol (design §8.4) and the commit DAG of a branch; the client that syncs and queries a
> branch is `sparq-e2ee-sync` ([below](#sync-a-branch-and-query-it)). Encryption + key material live **only** behind
> this crate: `sparq-core` / `sparq-engine` / `sparq-substrate` never link a cipher.
> What a broker, a pod, a member and a removed member each learn is in the
> [disclosure statement](https://sparq.jeswr.org/surface/encrypted-sync/#disclosure). An application that
> uses this profile owes its users such a statement (`STMT-1` in the draft).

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

let mut read = Capability::new_read(g.clone(), Secret32::random())?;       // {read}
let write = Capability::new_write(g.clone(), Secret32::random(), &publisher)?; // {read,publish}
let adm   = Capability::new_admin(g, &admin)?;                             // {admin}, distinct sk_admin
write.validate()?; adm.validate()?;                                       // separation invariants

read.grant.sign(&admin);              // after construction: it covers the read-secret digests
read.verify(&admin.public())?;        // well formed, signed by this admin, right secrets
# Ok::<(), sparq_e2ee_ng::Error>(())
```

Send it to a member. Both ends name the admin key they expect:

```rust
let wrapped = wrap_capability(&read, &admin.public(), &recipient.public())?;
let opened = unwrap_capability(&recipient, &wrapped, &admin_key_known_beforehand, Limits::default())?;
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

For browsers, build with `--features websocket` and add a second listener. It serves the same
topics under the same limits, with one protocol frame in each binary message:

```sh
cargo run -p sparq-e2ee-ng-broker --features websocket -- --listen 127.0.0.1:9425 \
  --listen-ws 127.0.0.1:9426 --allow-origin https://app.example
```

- No page can connect until `--allow-origin` names its origin; `*` lets all pages in. This keeps
  strange pages from using a broker that only their visitor can reach. It is not an access control:
  programs can send any origin, and those that send none are served.
- Pages on `https:` can connect only to `wss:`, so the TLS proxy must also forward WebSocket.
- In code: `Server::with_websocket(listener, origins)`.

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
  `ObjectId`/`CommitId`/`CapId`/`AuthorKeyId`), `ReadSecretDigest`, `Epoch`, and the zeroizing
  `Secret32`. Every "random" id is drawn from a CSPRNG and is **not** derived from
  plaintext/ciphertext (no convergent-encryption leakage).
- **`cbor`** — a minimal **deterministic** CBOR codec (RFC 8949 core deterministic:
  shortest ints, definite lengths, strictly-ascending map keys) with a fail-closed
  `Reader` enforcing explicit `Limits` (max string/array/map/depth; the same on 32-bit
  and 64-bit targets), rejecting
  non-canonical encodings + trailing bytes, and skipping negative-int extension keys
  while rejecting unknown mandatory ones.
- **`suite`** — algorithm agility with one bound v0 suite (`SUITE_V0`) and
  `check_suite`; `aead_seal`/`aead_open` (XChaCha20-Poly1305).
- **`keyschedule`** — domain-separated HKDF-SHA-256: `object_key` (binds K_read to
  repo/branch/epoch/object), `block_key`, `wrap_key`, their commitments
  `block_key_commitment` and `wrap_key_commitment`, and `read_secret_digest`, which names
  the read secret of a repo/branch/epoch inside admin-signed records.
- **`sign`** — `SecretSigningKey` / `PublicVerifyingKey` (Ed25519) for the three
  separated authorities.
- **`wrap`** — recipient-wrapped secrets: `wrap`/`unwrap` + `WrappedSecret`
  (X25519 ECDH → wrap key → AEAD; fresh ephemeral key + nonce per wrap; a stored
  `key_commitment`). This is ephemeral-*static* ECDH: **not forward-secret** —
  compromise of the recipient's long-term private key exposes previously recorded wraps.
- **`capability`** — `PublicGrant` (deterministic encode/decode, `cap_id`,
  admin `sign`/`verify`, exercise-time `check_epoch`, and a **branch set**: `ScopedBranch` +
  `branch_scope`/`set_branch_scope`/`covers_branch`), `Capability`
  (`new_read`/`new_write`/`new_admin`, `new_read_set`/`new_write_set` for a branch set with
  one `BranchReadSecret` each, `read_secret_for(&BranchId, Epoch)`, `publisher_key`/`admin_key`
  (the secret fields are private), `validate`, `verify(&admin)`,
  `encode_secret` → `Zeroizing<Vec<u8>>`/`decode_secret(bytes, &admin, limits)`),
  `wrap_capability(&cap, &admin, &recipient)`/`unwrap_capability(&sk, &wrapped, &admin, limits)` (the
  typed §4.2 secret-transfer path: encode-secret + recipient-wrap under the fixed
  `CAPABILITY_WRAP_AAD`, plaintext never handed to the caller), `delegate`
  (narrow-only, on a grant), and `delegate_capability` (the same on a whole capability,
  leaving out the secrets of dropped branches and authorities).
- **`envelope`** — `BlockEnvelope` (`seal_block`/`seal_block_random`/`open_block`,
  padded to `PAD_CLASSES`, a stored `key_commitment`, `digest`/`commit_id`) and `Commit`
  (author `sign`/`verify`, `encode`/`decode`).
- **`object`** — the object chunker for objects too large for one block:
  `seal_object`/`seal_object_with` split a plaintext into randomized leaf blocks
  and link them with internal **Merkle node** blocks whose child links
  (`{block id, chunk index, SHA-256(child envelope)}`) are authenticated *inside*
  the encrypted parent; `open_object` / `SealedObject::open` verify the whole tree
  and reassemble. `open_object_to(k_read, ctx, root, &mut store, sink, limits)` opens
  against a `BlockStore` (`get(&mut self, &BlockId) -> Result<Option<BlockEnvelope>>`,
  implemented for `BTreeMap<BlockId, _>`): it fetches each block once, when the walk
  reaches it, and writes leaf plaintext to any `std::io::Write`. `ObjectLayout` shapes
  it (`chunk_size`/`arity`), `ObjectLimits` bounds an untrusted block set, and `SealedObject::merkle_root`/`commit_id` is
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
- **`epoch`** — `EpochTransition` (`sign(&admin, &k_read)`/`verify`, monotonic-epoch check,
  `new_read_secret_digest` with `verify_read_secret(&admin, &k_read)`,
  `HistoryPolicy::{ForwardOnly, HistoryRekeyed}`) — the revocation mechanism.
- **`repo`** — the commit DAG of one branch: `Repo` (`admit`, `missing`, `draft`,
  `draft_transition`, `prune`), `Inbox` (blocks in any order → commits),
  `Materialized` over your own `Apply` state, `Snapshot`, `BranchTrust`,
  `EpochAuthority`.
- **`crdt`** (feature `crdt`, off by default) — `CrdtDataset`, an `Apply` that
  replays a branch into a `sparq-crdt` dataset; `dataset_id`.

## Sync a branch and query it

`sparq-e2ee-sync` (opt-in, `publish = false`) is a member's replica of one branch: durable
sealed commits, a local dataset, and SPARQL over it. Its
[README](../../crates/sparq-e2ee-sync/README.md) has a complete example and its limits.

```rust,ignore
use sparq_e2ee_sync::{BranchKeys, Client, Connection, ConnectionLimits, FileStore, Invitation, Settings};

// The admin. The keys open the admin's own client, too: `keys.admin()`.
let keys = BranchKeys::generate(["alice"], validity)?;             // names are only for the admin
keep(&keys.encode());                                              // secret, and the only copy
let (alice, bob) = (keys.writer("alice")?.encode(), keys.reader(Epoch::ZERO)?.encode());

// A member. Keep the invitation where you keep secrets: the store holds no keys.
let Invitation { branch, access } = Invitation::decode(&alice)?;
let mut client = Client::open(FileStore::open("./replica")?, branch, &access, Settings::default())?;

client.update("INSERT DATA { <urn:a> <urn:p> 1 }", &budget)?;     // stored, not yet published
let mut connection = Connection::open(transport, ConnectionLimits::default())?;
let report = client.sync(&mut connection, unix_now)?;              // fetch, then publish
let answer = client.query("SELECT * { ?s ?p ?o }", &budget)?;      // local, never waits
println!("at {:?}, missing {:?}", answer.at, answer.gaps);
```

- An invitation is a secret, and its recipient trusts the admin key in it. Hand it over on a channel
  that nobody else can read, and where the recipient can tell that it comes from the admin.
  `Invitation::join` puts those to several epochs together.
- Show `gaps`. If they are empty, nothing is *known* to be missing; the broker can still have
  hidden a commit that nobody refers to.
- `report.complete` is false if the broker refused or rate-limited something, or if an own commit is
  not uploaded yet: see `refused` and `client.unpublished()`, wait, and call `sync` again. If that
  changes nothing, or after an error, open a new `Connection`; nothing is lost.
- `query` and `update` refuse `SERVICE` and `LOAD`. Entry points of the engine that you call on
  `client.graph()` do not refuse `SERVICE`.
- To follow a branch, call `connection.wait()` and `sync` when it returns true, and `sync` from
  time to time anyway.
- Where a thread must not block, put the client in a `RefCell`, implement `AsyncTransport`, and
  await `Client::sync_async(&client, &mut connection, unix_now)`. Never hold a borrow of the client
  across an `await` of your own. Between two steps, `query` answers from the dataset as it was before, and
  `update`, `import` and `begin_epoch` work. If `report.complete` is false because of such an edit,
  sync again. Dropping the future is safe, and the connection stays usable.
- Without a broker, `PodRelay` keeps the sealed data as files on a Solid pod. Implement `Pod` (HTTP
  with the user's login), pass `PodRelay::new(pod, container)` to `Connection::open_async`, and use
  `sync_async`. After the first sync of each epoch the administrator has to give the members access:
  read for all, and append on the uploads for publishers. [pod-relay.md](references/pod-relay.md)
  has an example and the rules. A pod sees more than a broker: WebIDs, the access rules, and
  who reads what.
- For programs that can hold neither keys nor data, `sparq-e2ee-queryd` answers SPARQL over HTTP. It is a
  server that you invite as a reader, so whoever runs it can read the whole branch, every query and
  every answer: [query-server.md](references/query-server.md).
- A `Store` that cannot write to disk at once implements `persisted`. An edit is saved once
  `client.persisted().await` returns `Ok`; `sync_async` waits for that before it publishes.
- To remove a member or to add a writer, make the keys of the next epoch, with the writers that it
  has from then on. In this order:

  ```rust
  client.sync(&mut connection, unix_now)?;            // the admin's; edits it lacks will not count
  let next = keys.next_epoch(["alice", "carol"], validity)?;
  keep(&next.encode());                               // without it the store does not open again
  next.begin(&mut client, HistoryPolicy::HistoryRekeyed)?;
  client.sync(&mut connection, unix_now)?;            // before anybody is invited
  let carol = next.writer("carol")?;                  // starts from a snapshot
  ```

  Members that stay `import` each `access` of their new invitation. Whoever gets none is removed.
  `Client::begin_epoch` does the same with access that you issued yourself.
- When `report.refused` has `NotAdmitted`, the validity may be over: invite again from
  `keys.renew(validity)`.
- `EpochClosed` from `begin`: another device of the admin began that epoch. `sync` and follow it.
- If `conflicting_transitions()` is not empty, two devices began the same epoch, or somebody else has
  the admin key. Members agree once they have access to both epochs. Begin another
  epoch, since the losing one may have been meant to remove a member.
- If `report.wrong_snapshots` is not empty, an epoch began with a snapshot that does not say what the
  history here says, and members who started from it see something else. Show it to the user, who has
  to tell them: their clients cannot know. If this client started from a snapshot itself, that one may
  be the wrong one. After another epoch, begun by an admin's client that is right, invite those who
  started from the wrong one again under another name, so that they get access to that epoch only, and
  let them open an empty store. `client.snapshots()` lists all that were compared.
- A new member can ask one who has the history whether `client.snapshots()` there has the commit that
  `client.started_from()` names here, as `Same`. Let them compare it in person or on a channel of
  their own, not one of the admin or the broker. Why there is no better way:
  [design](../../research/e2ee-snapshot-verification.md).
- To keep a store small, open it with `Settings { prune: true, ..Settings::default() }`. After a sync, the
  history before an epoch is dropped if the epoch began with a snapshot that this client made or found
  right; `client.pruned_to()` names it. Answers and lost writes stay the same, and own edits are kept. The epoch that goes
  on is never pruned, so in a long one the admin can begin another with the same members and
  `HistoryRekeyed`. If two devices of the admin began the same epoch and this client learns of the winner
  late, it takes no edits until there is a snapshot of that one ([why](../../research/e2ee-history-pruning.md)).
- Your own `Store` has a `remove`. It must not reach the disk before the `durable` writes that came before it.
- `lost_writes()` lists only the latest attempt at an outstanding edit. If any attempt counts
  or still waits for parents, none is listed. Ask the user before calling `reissue_lost()` or
  `discard_lost()`. After an interrupted reissue, reopen the store and retry.
- Never run two copies of one store. After restoring a backup, `sync` before the first edit.
  When the client detects a shared replica id, it makes lost adds again under a new id.
  Removals name every dot the add has had, but shared dots only where live for the same quad.
  The client checks all replacements against a copy of the local dataset before storing any.

## In a browser

`packages/e2ee-sync` (opt-in, not on npm) is `sparq-e2ee-sync` for a page or a worker, with a store in
IndexedDB and a WebSocket to the broker. The bundle is `crates/sparq-e2ee-wasm`; build it with
`npm run build:wasm` there. The [README](../../packages/e2ee-sync/README.md) lists the limits,
[`src/index.d.ts`](../../packages/e2ee-sync/src/index.d.ts) every method.

```js
import { BranchKeys, Replica, init } from "@sparq-org/e2ee-sync";
await init();

const keys = new BranchKeys(["bob"], new Date("2030-01-01"));     // the admin
const [own, bobs] = [keys.admin(), keys.writer("bob")];           // Uint8Arrays, and secrets

const replica = await Replica.open({ store: "notes", invitations: [own] });
await replica.update('INSERT DATA { <urn:a> <urn:name> "Alice" }');     // resolves once on disk
const { results, epoch, gaps } = replica.query("SELECT * { ?s ?p ?o }"); // SPARQL JSON results
replica.follow("wss://broker.example/", { signal, onSync, onError });   // until `signal` aborts
```

- Start the broker with `--listen-ws` and `--allow-origin <origin of the page>`
  ([above](#talk-to-a-broker)). A page on `https:` needs `wss:`, so a TLS proxy.
- The page decides where keys and invitations are kept: the IndexedDB database holds none, and
  `Replica.open` wants all invitations again each time. JavaScript cannot erase them from memory,
  and every script of the origin can get at them. Never put them in a URL that a server sees.
- One tab or worker at a time can open a store; the others get an error. Share it from a
  `SharedWorker`, or give each tab a store of its own, which is another replica.
- `Replica.open({ …, prune: true })` drops old history, as `Settings::prune` does
  ([above](#sync-a-branch-and-query-it)).
- Ask for `navigator.storage.persist()`. Otherwise the browser may delete the database, and with it
  edits that were not sent.
- `onSync` runs after each sync: query again if `report.accepted` or `report.superseded` is not empty,
  and show `report.refused`, `report.gaps` and `report.wrongSnapshots`. `follow` rejects only if the store failed. Then open
  the replica again.
- Errors have a `code`: `epoch-closed` means to ask the admin for an invitation to the next epoch and to
  `import` it, `read-only` that this member cannot write.
- To remove Bob, as the admin: `await replica.sync(url)`, `next = keys.nextEpoch([], until)`, keep
  `next.encode()`, `await replica.beginEpoch(next)`, `await replica.sync(url)`, then invite those who stay.

## Replicating a branch

This is what `sparq-e2ee-sync` does for you.

`Repo` decides which signed commits count and in which order they are replayed. It
does no networking: move the blocks yourself.

```rust,ignore
let mut repo = Repo::new(trust, epoch_0_authority, RepoLimits::default())?;
let mut inbox = Inbox::new(trust.repo, trust.branch, max_bytes);
inbox.add_read_secret(epoch, k_read.clone());
let mut dataset = Materialized::new(CrdtDataset::new(&trust.repo, &trust.branch));

// Receiving. Blocks and commits can arrive in any order.
inbox.retry();                                // what an earlier loop did not get
inbox.want(announced);
loop {
    let mut progress = false;
    for bytes in fetch(&inbox.missing())? {   // what is to be had of it, in this order
        progress |= inbox.add_block(&bytes)?;
        for (sealed, commit) in inbox.take_ready() {
            store(sealed);
            let report = repo.admit(commit);  // see report.status, report.superseded
            // Status::Evicted: not held. Offer it again after its parents.
        }
    }
    for id in repo.missing().collect::<Vec<_>>() { inbox.want(id); }
    if !progress && !inbox.postpone() {
        break;                                // nobody has the rest at the moment
    }
}
dataset.update(&repo)?;                       // dataset.state().state(): the quads

// Writing. If someone else supplied k_read, check it once before the first write.
repo.confirm_read_secret(&grant, &k_read)?;
let draft = repo.draft(vec![envelope.encode()])?;
let sealed = draft.seal(&k_read, &publisher)?;
```

- **Same commits, same result.** What counts depends on the set of admitted
  commits, not on arrival order. Local limits (`RepoLimits`) only delay a commit.
- **A full quarantine drops commits** (`Report::evicted`). To repair in little memory,
  fetch only the first id of `missing()` and ask again. This ends with any limit.
- **Epoch 0 needs the same publisher set everywhere.** `EpochAuthority::from_grants`
  must get the grants of *all* publishers, over a channel no relay controls; it
  cannot detect a missing one.
- **An epoch number can have several read secrets**, one for each competing transition.
  Give `Inbox` all of them. A commit that opened under the wrong one is rejected as
  `Rejection::WrongReadSecret`, for that id only.
- **A transition closes its epoch.** An old-epoch commit counts only if the
  transition descends from it. The others are in `Report::superseded`, and nothing
  re-issues them for you. Ask the user before re-issuing if there are
  `conflicting_transitions()` or if the commit had already counted. Do not re-issue
  what is in `Report::before_base`: it is older than the base snapshot, which contains
  it if it counts.
- **One commit, one payload.** A delta commit names at most one operation object.
  `seal` refuses more, and so do receivers.
- **An odd object is not a malformed one.** A larger padding class than needed, padding that is
  not zero, and any order of positions are accepted on every replica. Do not add checks of your
  own: they would make replicas differ. Annex A of `site/specs/e2ee-sparql.typ` has all checks on
  objects. With `BR-5`, `BR-6` and `ED-1` to `ED-8` it is the full list of what decides which
  commits count.
- **Skipped is not rejected.** A commit whose payload cannot be read or is refused by
  the state still counts, with its descendants, and changes nothing
  (`Materialized::skipped`).
- **Writes stop when a later epoch is known.** `draft` then fails until its
  transition has been admitted. Report new grants with `note_grant`.
- **Pruning is final.** `prune(&snapshot)` drops the covered commits. Persist the
  snapshot first, and prune only what is known to have reached the admin; otherwise
  `rebuild_required()` can name a transition this replica cannot adopt. A snapshot lists
  the transitions before it, so this also works after `Repo::restore`, once the
  transition is admitted again. `sparq-e2ee-sync` prunes only at a transition that counts
  ([design](../../research/e2ee-history-pruning.md)).
- **A snapshot is a claim by its author.** Admission never looks at it. A replica that has the
  history can compare: `repo.expected_snapshot(&transition_id, &mut CrdtDataset::new(..))` is equal to
  the snapshot of an honest admin. Report a difference, and change nothing because of it.
- **`Inbox` has one size limit** for blocks, half-read commits and commits that you did
  not take yet. Call `take_ready` after each block. 40 MiB is enough for every valid commit,
  one at a time and without its snapshot: its commit object and its operation object have at
  most `MAX_OBJECT_SIZE` each, counting padding.
- **`Inbox::missing` names only what the first wanted commits need**, as many as are likely to
  fit. If `add_block` returns `true` for nothing that arrives, call `postpone()`: it moves these
  commits to the back, so that one that never completes does not hold up the others. Do not go by
  whether something arrives: another block can have the id that was asked for. Postponed commits
  are left out until you call `retry()`, for example on a new connection. `forget` gives a commit
  up.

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
  `verify`-ed before it is wrapped, and the plaintext is zeroized rather than
  handed to you. `PublicGrant::encode`
  carries **no** secret field and `PublicGrant::decode` **rejects** a
  secret field if one is present.
- **`PublicGrant` and `EpochTransition` are for members, not for a broker.** Both name the
  repository and branch, and carry stable read-secret digests. Give a broker an
  `AdmissionGrant` and an `EpochAdvance` instead.
- **Opening a capability needs the expected admin key.** `decode_secret` and
  `unwrap_capability` run `Capability::verify(&admin)` and return nothing unless the grant is
  signed by that admin and every secret is the one that signature covers. A wrong read secret is
  `Error::Integrity`, a missing or extra one `Error::Separation`, another signer
  `Error::BadSignature`. Take the admin key from somewhere other than the capability. You still
  check the repository, `validity` against the current time, and `check_epoch`.
- **A read secret is for one epoch, the grant's own.** A grant may be exercised later
  (`check_epoch`), but `read_secret_for(&branch, epoch)` returns `None` for any other epoch.
  No other accessor returns a read secret.
- **Sign a grant last.** The capability constructors fill in `read_secret_digests` from the
  secrets, and `set_branch_scope` clears them; both change the signed bytes. A grant with `read`
  authority and no digests is malformed.
- **A new epoch's read secret is checked against the transition.** Call
  `EpochTransition::verify_read_secret(&admin, &k_read)` with the secret you received; it checks
  the signature too. `EpochTransition::sign` takes the new secret and refuses a digest that is
  not its own.
- **The opaque header is AD-bound, not serialized.** `open_block` needs the same
  `BlockContext` (repo/branch/epoch/kind) used to seal; those fields are
  authenticated but never appear in `BlockEnvelope` (design §5). A wrong context
  fails closed as `Error::Decrypt`.
- **One envelope, one key.** `open_block` and `unwrap` compare the stored `key_commitment` with
  the one from your key before decrypting; a mismatch is `Error::Decrypt`. So all readers who can
  open an envelope hold the same read secret. `suite::aead_open` is the plain cipher without
  that check; use the envelope and wrap functions.
- **A chunked object's block set is exact, and chunk 0 is the root.** `open_object`
  wants *exactly* the object's blocks (root included) — an extra, missing, or
  duplicated block is rejected, not ignored, so filter a larger store by
  `object_id` first. Only the Merkle root may occupy `ROOT_CHUNK_INDEX` (0), and a
  child that disagrees with the digest/position its encrypted parent recorded fails
  with `Error::Integrity` *before* its plaintext is used. Chunking is deliberately
  **not** content-defined: boundaries and block ids never derive from plaintext, so
  cross-object deduplication is intentionally sacrificed (design §2).
- **Streamed plaintext counts only after `Ok`.** `open_object_to` authenticates each leaf
  before writing it, but a later block may still be missing or wrong, so on an error the
  sink may already hold a truncated object. It takes the sink by value and returns it only
  on success; on failure the sink is dropped. Pass one that discards its content on drop
  (a `Vec`, a self-deleting temporary file). With a named file or `&mut sink`, delete the
  output yourself on `Err`; dropping a `BufWriter` writes its buffer out. The store is
  untrusted; one that receives bytes from a peer must decode them with `Limits`. The
  root you pass is only known to be sealed under the read secret: if you know which
  object you want, compare `root.commit_id()` first.
- **Revocation is not retroactive.** An `EpochTransition` mints a fresh topic/key
  set and re-keys *future* writes; it cannot erase plaintext or keys a former member
  already obtained. `HistoryPolicy` is an honest disclosure of that, not a secrecy
  guarantee.
- **Delegation only narrows.** `delegate` rejects any child grant that widens the
  branch set, authority set, validity window, or epoch bound relative to its parent, and any
  parent that the signing admin did not sign.
  The epoch bound is the child's own signed `PublicGrant::max_epoch` ceiling — the
  child keeps the parent's exact `epoch`, so a narrowed grant never claims an epoch
  that disagrees with the topics it carries.
- **`max_epoch` is enforced only where you call `check_epoch`.** `verify` checks
  the admin signature, not the epoch: a signed grant past its `max_epoch` still
  verifies. This crate never sees a "current epoch", so a client that admits a grant must also call `PublicGrant::check_epoch(current)`,
  which accepts the inclusive range `epoch ..= max_epoch` (unbounded above when
  `max_epoch` is `None`) and otherwise fails with `Error::EpochOutOfRange`.
- **A branch set needs one read secret per branch.** A grant is scoped to one
  or more branches (`Delegation::branches` selects a subset out of the parent's set;
  `None` inherits it), and each branch in scope carries its own epoch-specific topic,
  so delegation never invents routing material and re-delegation can never recover a
  branch an ancestor dropped. The set is canonical (ascending, primary = lowest, topics
  distinct) and admin-signed. The signed grant alone is still not a decryption key: a
  `Capability` with `read` authority must bear a read secret for **exactly every** branch
  in scope, all different. Build one with `new_read_set`/`new_write_set`; `new_read`/
  `new_write` take one secret and fail with `Error::Separation` on a multi-branch grant,
  as does decoding one that lacks secrets. The secrets are only in `encode_secret`
  output; the public grant, and so `cap_id`, has their digests. A single-branch capability
  omits both branch-set fields.
- **Delegate capabilities with `delegate_capability`.** `delegate` returns only a public
  grant; pairing it with the parent's secrets by hand risks handing over a dropped
  branch's secret. `admin` cannot be delegated this way: the child would hold the
  parent's unconstrained admin key. Narrowing limits the child, not someone who also
  holds the parent capability.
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

## Test another implementation

[`crates/sparq-e2ee-ng/tests/fixtures`](../../crates/sparq-e2ee-ng/tests/fixtures/README.md) has JSON
cases with exact octets for opening objects, checking capabilities and deciding which commits count, and
cases without octets for a relay and for requests that a client must refuse. The expected outcomes follow
from the draft, not from this crate. They test behaviour only: no case shows that anything stays secret.

## Learn more

- Design record: [`research/e2ee-nextgraph-variant-gpt56-2026-07.md`](../../research/e2ee-nextgraph-variant-gpt56-2026-07.md)
- Broker crate: [`crates/sparq-e2ee-ng-broker`](../../crates/sparq-e2ee-ng-broker/README.md).
- The JavaScript package: [`packages/e2ee-sync`](../../packages/e2ee-sync/README.md).
- Complementary simpler baseline (Profile CS) + threat-model handoff: design §3, §9.
- The vetted-crypto, standards-interop sibling for *signing* RDF (not confidentiality):
  [`verifiable-credentials`](../verifiable-credentials/SKILL.md).
