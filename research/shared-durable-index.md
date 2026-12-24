<!-- sq-54zxy / #3212: design record only. No engine code ships with this file. -->
# A shared durable index for N instances of the Solid/LWS server (sq-54zxy)

> **Status: DESIGN RECORD, proposed.** Nothing described in §6 to §8 is built. The issue
> asks for research first and no code, and this record adds none.
>
> Issue: **#3212** · Blocks: phase P2b of **#7187** (list of P2b items in **#7190**) ·
> Origin: **#1248** item 4 · Related: **#918** (backup, change stream, point-in-time
> recovery), **#1035** (change-stream design), **#6330** (versioned object deletes),
> **#7557** (online snapshot, merged), **#7548** (drain handover, open).
>
> Relation to [`adr-horizontal-scaling.md`](./adr-horizontal-scaling.md): that ADR covers a
> `sparq-server` cluster and predates the group journal, the embedded LWS index, the object
> blob plane and online snapshots. This record covers the **embedded LWS index** only. It
> keeps the ADR's single sequenced writer and its rule that the log store is the fencing
> point. It changes the order: replicas come first and sharding last (§9).
>
> Every statement about sparq was read from `main` at `b7ec56763`. Where this record and the
> code disagree, **the code wins and this record is the bug**. No timings, sizes or prices
> appear here; costs are described by what grows with what.

---

## 1. Decision

1. **Stage 1: one writer and read replicas fed by a retained copy of the journal.** Frames
   already written to `txn.log` are copied, unchanged, into a **ship log**. A replica starts
   from an online snapshot and applies the frames. By default a replica asks the writer for
   its committed position before each answer, so it is never behind an acknowledged write.
2. **Stage 2: automatic failover through a lease and a shared, fenced log.** The commit point
   moves to a create-only object in an object store. The lease only chooses who tries to
   write. The log refuses the old writer.
3. **Stage 3: partition writers by pod**, only if one writer is shown to be the limit.

The evidence supports the expected order, with three corrections:

- **Tokens and staleness bounds are not enough as the default.** Existing Solid clients do
  not send a position token, and a revoked reader must not be served by a lagging replica. So
  the default is a position check at the writer, and bounded staleness is opt-in (§6.6).
- **A lease alone does not make failover safe**, whatever its timing. The log must reject the
  old writer (§7).
- **Failover from an asynchronous copy can lose more than the last few writes**, because the
  writer deletes replaced blob bytes right after the commit (§4.2). Stage 1 therefore offers
  no unplanned promotion.

## 2. What exists today

### 2.1 The index and its journal

- The server embeds one directory-backed `Graph`. One actor thread owns it
  (`crates/sparq-lws-core/src/store/embedded.rs:365`). The actor runs queued jobs as a group,
  and withholds **every** reply, reads included, until the group is on disk.
- An update is evaluated on a fork, resolved to a flat list of `TxnOp`s and journaled as one
  frame (`crates/sparq-engine/src/update.rs:1227`, `:1299`). `CLEAR` and `DROP` are resolved to
  the triples they remove, so replaying a frame evaluates nothing.
- A frame is `WTX2` magic, record count, body length, body, checksum, `DONE` marker
  (`crates/sparq-core/src/lib.rs:8742`). Records name graphs and terms by value. They hold no
  dictionary id and no slot number, so a frame means the same thing on another machine and
  after a compaction. Blank node labels are stored as written.
- A frame holds **no** sequence number, store identity or writer identity.
- `commit_group` appends the group's frames, syncs once, writes the per-graph WAL bytes, and
  then may checkpoint (`crates/sparq-core/src/group.rs:91`). A lone job uses the immediate
  path with the same order.
- A checkpoint syncs the WALs, publishes the manifests, then **truncates `txn.log`**
  (`crates/sparq-core/src/checkpoint.rs:159`). The journal is a recovery record, not a log
  that a follower can read later.
- Reopen replays the WALs, then the retained journal, through `redo_txn_op`
  (`crates/sparq-core/src/lib.rs:2665`), which is idempotent.
- Compaction checkpoints, writes a new base next to the old one and swaps directories. Slot
  numbers may change.
- Some core methods write to `wal.log` without a journal frame. The LWS actor uses only the
  journaled path.
- The directory lock is a local file lock held for the life of the handle and of its
  snapshots (`crates/sparq-core/src/dir_lock.rs`). `open_read_only` takes it shared, so a
  second process cannot follow a live directory. It is not a lock between hosts.

### 2.2 The server around it

| Part | Today | Consequence for N instances |
|---|---|---|
| Solid write preconditions | Read metadata, check, then write, as separate actor jobs under a lock in the process (`ldp/handler.rs:1134`, `:1292`, `:1476`, `:1684`) | Two processes cannot both accept writes without moving the check into the commit |
| LWS mode | Per-resource locks in the process, plus journaled intents | Same |
| Blob plane | Bytes first under a new random key, then the index commit; the object backend is shared, the filesystem one is not | Bytes under a key never change. A replica on another host needs the object backend |
| Blob reclaim | Replaced bytes are deleted right after the commit (`store/mod.rs:1251`) | An index that is behind can name bytes that are gone |
| Reconciler | Deletes old unreferenced bytes, judged by upload time (`store/reconcile.rs`) | Only the writer may run it, and only from an index that is current |
| Reads that write | A read may fold a long append chain (`store/mod.rs:1092`) | A replica must switch this off |
| ACL and body caches | Checked against the index on use (`acl_cache.rs`, `body_cache.rs`) | Correct on a replica, relative to its own index. No invalidation messages needed |
| Verified-token cache | Per instance, with an expiry | Unchanged |
| DPoP `jti` replay | In memory by default; shared through the `redis-replay` feature, which fails closed | Must be shared once two instances accept authenticated requests |
| DPoP session keys | In memory, never stored | A session is valid on one instance; elsewhere the client repeats the full proof |
| Notifications | Subscribers held in memory; WAC rechecked per frame | Only changes seen by that instance are delivered |
| LWS grants, subscriptions | Loaded at start, then kept in memory | A replica must refresh them from applied frames |
| Encryption key records | Seal counts reserved in the index | A promoted index must retire its write keys, as restore does (`store/blob_crypt.rs:225`) |
| Snapshot | A barrier job compacts and copies the index, lists the blob keys, publishes by rename and pins the blobs (`store/embedded/snapshot.rs`) | This is the bootstrap image for a replica |
| Remote index mode | N servers may use one `sparq-server` over HTTP, with a writer-epoch record in each update (`store/sparql.rs:1177`) | Fencing by a checked epoch already has a precedent here. The index server is still one process |

`crates/sparq-serve/src/change_stream.rs` already has segments, sequence numbers, retention
and explicit gaps. It finds changes by comparing whole datasets and belongs to the
`sparq-server` generation ring. This design reuses its retention and gap rules, not its
capture. #1035 names log-based capture as the alternative; the ship log is that alternative.

No earlier branch, pull request or issue in this repository attempted log shipping for the
LWS index.

## 3. What the server must guarantee

"Acknowledged" means that the client could have received the success response.

| # | Need | Exact rule | Source |
|---|---|---|---|
| C1 | Read your writes | After a client's write is acknowledged, that client's next read, on any instance, reflects that write or a later one. The client sends nothing extra | Today's behaviour; Solid clients read right after writing |
| C2 | No going back | One client's successive reads, on any instances, never move to an older state | Today's behaviour |
| C3 | Conditional writes | `If-Match`, `If-None-Match` and the write they guard are one step in a single order of commits. Of two writes with the same `If-Match`, at most one succeeds. A strong validator names one representation for ever, across failover too | [RFC 9110 §13.1.1, §8.8.1][rfc9110] |
| C4 | Authorization | A request that arrives after an ACL change is acknowledged is judged by that ACL or a later one, on every instance. Losing the ability to check means refusal | [WAC][wac] effective ACL; today's behaviour |
| C5 | Containment | A resource, its containment triple and any parents created for it appear and disappear together | [Solid Protocol][solid] §5.3, §5.4 |
| C6 | Notifications | An event is sent only after its commit is durable. A reader who follows an event finds at least that state. Lost events are allowed; the client reads again on reconnect. WAC is checked per frame against state that meets C4 | [Solid Notifications][notif]; `notifications/mod.rs` |
| C7 | DPoP replay | One `jti` is accepted at most once **across all instances** inside its window. If the shared store does not answer, the request is refused | [RFC 9449 §11.1][rfc9449] |
| C8 | Bytes and index agree | A served body matches the ETag and content type sent with it. Bytes named by any index that may still serve or be promoted are not deleted | `store/mod.rs` |
| C9 | Durability | An acknowledged write survives a process crash. Any mode in which it may not survive the loss of a host says so | Today's behaviour, first half |

C3, C4 and C5 need **one total order of commits per storage**. That fact, more than any
throughput argument, decides the architecture.

## 4. Failure modes any design must answer

### 4.1 The list

| Failure | Question |
|---|---|
| Split brain | Two instances believe they are the writer. Who refuses the second commit? |
| Paused former writer | A writer stops for longer than its lease, then resumes in the middle of a commit, a read or a delete |
| Partial upload | A crash leaves half a log entry, or an upload whose outcome is unknown |
| Clock skew | Which decisions compare clocks of different machines, or assume that they run at the same rate? |
| Lease lost during a commit | The entry was sent, the lease ended, and no answer came |
| Failover loss window | Which acknowledged writes can disappear? |
| Rolled-back disk | The writer restarts from an older volume copy and issues used sequence numbers again |
| Storage cost | What grows with replicas, commits and slow followers? |

### 4.2 Why a lost tail can cost more than the tail

A resource points to blob `X`. A `PUT` stores blob `Y`, commits the pointer change, and the
writer deletes `X`. The host dies before that commit is shipped. A replica promoted now still
points to `X`, which is gone. The client has lost **both** versions, although the older one was
durable for a long time.

So a design may promote a possibly lagging copy only if bytes are kept until the commit that
dropped them is safe off the host. This rule holds for every asynchronous design, and is why
"promote the replica and accept a small loss" is not offered in stage 1.

## 5. The options

### 5.1 What others do

| System | Relevant facts |
|---|---|
| S3 API | `PutObject` takes `If-None-Match: *` (create only) and `If-Match` (compare and swap on ETag). A lost race is `412`; a conflict in flight is `409` and must be retried [[s3][s3]]. The Rust `object_store` crate, already used here, exposes both as `PutMode::Create` and `PutMode::Update` [[os][os]] |
| SlateDB | A log-structured store on an object store. Each writer raises `writer_epoch` in the manifest by compare and swap, then writes an empty entry at the next log slot. The old writer loses its next create-only write and stops [[slate][slate]] |
| Delta Lake | Commits are numbered log files made visible by put-if-absent [[delta][delta]] |
| Litestream | A lease object with a generation and an expiry, changed only by ETag compare and swap. Its source warns that several S3-compatible stores, MinIO among them, ignore `If-Match` on **delete**, so it releases by a conditional put [[lites][lites]] |
| LiteFS | One primary by a time lease; transaction files shipped asynchronously with a rolling checksum. A replica takes a new snapshot when its position is gone or its checksum differs. It documents the loss window [[litefs][litefs]] |
| PostgreSQL | Log shipping is asynchronous by default and has a loss window. A replication slot keeps log for a slow standby and can fill the disk, hence a cap. Failover needs a way to stop the old primary [[pgha][pgha]]. Each recovery starts a new **timeline** that records where it branched, so old and new histories cannot be confused [[pgtl][pgtl]] |
| Neon | Commits go to a quorum of log keepers; a new writer is elected by term and recovers the log first [[neon][neon]] |
| Raft | A leader must confirm with a majority that it still leads before it answers a read-only request; the alternative relies on bounded clock drift [[raft][raft]] |
| etcd | Its documentation says that a lease does not by itself give mutual exclusion; the protected resource must check a version or token [[etcd][etcd]] |
| Kubernetes | The leader election client "does not guarantee that only one client is acting as a leader (a.k.a. fencing)" and tolerates clock offset, not a difference in rate [[k8s][k8s]]. `ReadWriteOnce` limits a volume to one node, not to one pod [[k8spv][k8spv]] |
| turbopuffer † | A write-ahead log per namespace on object storage, one file per write batch [[turbo][turbo]] |

Other RDF stores:

| Store | Relevant facts |
|---|---|
| Jena with RDF Delta | An append-only log of RDF patches, each naming its predecessor; the log server refuses a patch that does not follow the head, and replicated Fuseki servers replay it. Replay is idempotent. The project says it is to be archived [[rdfd][rdfd]]. **Closest prior art to stage 1** |
| Oxigraph | Once had a read-only "secondary" that followed a primary's RocksDB directory. It was removed as "quite buggy" [[oxi][oxi]] |
| GraphDB | Raft cluster of at least three nodes, with an optional cluster proxy [[gdb][gdb]] |
| Stardog † | Coordination through ZooKeeper; a write is acknowledged when every member has committed, and a failing member is expelled. Has read-replica nodes [[star][star]] |
| Neptune † | One primary and read replicas over a shared volume; replicas may lag [[nept][nept]] |
| Virtuoso † | A publisher sends graph changes to subscribers [[virt][virt]] |

† The page could not be opened from the research session. The claim rests on search excerpts
of that page and should be checked before anyone relies on it. No decision here depends on it.

RDF Delta, GraphDB, Stardog and Neptune all put writes into one order before replicas apply
them. None of the four merges independent writes afterwards.

### 5.2 Assessment

| Option | C1, C2, C4 | C3, C5 | C8, C9 | Verdict |
|---|---|---|---|---|
| **A. Several processes on one directory** | No: the overlay and dictionary are in memory | No | Files are written in place | **Reject.** The lock forbids it, and Oxigraph's removed mode shows the cost |
| **B. Active/active, merge later (CRDT)** | No | No: at-most-one `If-Match` and the current ACL need a total order | Deletes unsafe while a peer may still refer to the bytes | **Reject** for this index. `crates/sparq-crdt` serves collaborative documents |
| **C. N servers, one remote `sparq-server`** | Yes | Yes, by guarded updates | One host | **Keep as is.** It exists and is fenced, but leaves the index a single point and adds a network round trip per index operation |
| **D. One writer, log-shipped replicas** | Yes with the position check | Yes: one writer | C8 by waiting; C9 unchanged until stage 2 | **Stage 1** |
| **E. D plus a lease, with no fence at the log** | A paused writer may answer or commit | Broken by a paused writer | Loses the tail, and §4.2 | **Reject** |
| **F. D plus a lease and a fenced shared log** | Yes | Yes | No acknowledged write lost | **Stage 2** |
| **G. The whole index on an object store** | Yes, single writer | Yes | Yes | **Reject for now.** It replaces the mmap base, the WALs and the manifests. F gets the same durability from the journal alone |
| **H. Raft among index nodes** | Yes, with read-index | Yes | Yes | **Defer.** Needs three nodes, membership, elections and snapshots. The best choice if there is no object store with conditional writes. The entry format in §6 could be its payload |
| **I. A writer per pod** | Per pod | Per pod | As F | **Stage 3**, on top of F |

### 5.3 Failure modes of the realistic options

| Failure | D, stage 1 | E, lease only | F, stage 2 | H, Raft |
|---|---|---|---|---|
| Split brain | No second writer can be elected. An operator who starts two gets two timelines, and a replica refuses to cross between them | **Both commit** | The second create of a log slot fails | Majority vote |
| Paused former writer | Cannot be replaced, so it is just slow; replicas in the default mode wait, then refuse | **May commit and delete** | Loses its next create and stops; deletes follow a fenced commit | Term check |
| Partial upload | Entry checksum; torn tail dropped and rebuilt from the journal | Same | An object is visible whole or not at all. Unknown outcome: read the slot back | Log matching |
| Clock skew | No clock comparison between hosts | **Safety depends on it** | Affects how soon failover happens and reads at the old writer, never the log | Only with lease reads |
| Lease lost in a commit | Not applicable | **Undefined** | The slot has one winner; the loser discards its state | Resolved by the next leader |
| Loss window | A lost host loses its unshipped tail; no automatic promotion | **Tail, and §4.2** | None for acknowledged writes | None with a majority |
| Rolled-back disk | New timeline; replicas ahead of the branch start again | Not detected | The shared log is ahead, so the writer catches up first | Can break the vote if state is lost |
| Storage | One index per replica, one capped log, one shared copy of the blobs | Same | Plus the shared log. Requests grow with **commit groups**, not with writes | One index and log per node |

## 6. Stage 1, the first slice

Scope: Solid mode, embedded index, object blob plane (or a volume that all instances mount),
one writer named in the configuration, planned handover only.

### 6.1 Position

A position is `(timeline, seq)`.

- `timeline` is a random 128-bit value made **each time a writer opens the index**.
- `seq` is a 64-bit counter that rises by one per journal frame and continues across
  timelines.

The position lives **inside the index**, as one quad in a reserved graph, following the
writer-epoch record that the remote mode keeps:

```text
GRAPH <urn:x-sparq-lws:index-position> {
  <urn:x-sparq-lws:index-position> <urn:pss:index#position> "<32 hex digits>.<decimal seq>"
}
```

Each commit deletes the old value and inserts the next one, in the same frame as its own
changes. This is the key choice of the slice:

- every journal frame identifies itself, with no change to the `WTX2` format;
- a snapshot carries its position with no extra file;
- a replica's applied position changes atomically with the data;
- after a crash, the index says exactly which frame came last.

The cost is two small records per frame and one hot single-triple graph.

Alternatives rejected: a `WTX3` frame with header fields (older builds could not open the
store, and the position would still be missing from snapshots); a position file next to the
index (two files that must agree after a crash).

### 6.2 On-disk format

Directory `<data>/ship/`, beside `<data>/index/`, so compaction never moves it. Files are
`<first seq, 20 digits>.seg`. Integers are little-endian, as in the journal.

```text
segment header
  magic            8 bytes   "SPQSHIP1"
  timeline        16 bytes
  parent timeline 16 bytes   zero when there is none
  parent seq       8 bytes   last seq of the parent that this timeline builds on
  epoch            8 bytes   zero in stage 1; the lease epoch in stage 2
  first seq        8 bytes
  checksum         8 bytes   Wal::checksum over the fields above

entry, repeated
  seq              8 bytes
  frame length     4 bytes
  frame            the exact bytes of one WTX2 frame, from magic to DONE
  checksum         8 bytes   Wal::checksum over seq, frame length and frame
```

One entry is one frame, which is one commit. A group is several consecutive entries, and any
prefix of the log is a state that the writer passed through. A new segment starts at each open
and at a size limit. The checksums detect damage, not tampering; the transport must provide
authenticity (§6.4).

### 6.3 Writer

A `ShipLog` in `sparq-core` owns allocation and refuses mistakes:

1. The caller asks for the next position and adds the delete and insert to its delta.
   `commit_txn_ops_checked` refuses a delta without exactly that pair while shipping is on.
2. Every write that would bypass the journal is refused while shipping is on, before it
   changes anything. A forgotten path then fails, instead of leaving replicas silently wrong.
   `restore_in_place` clears the ship log.
3. After the journal sync, and before `checkpoint_if_due`, the entries are appended to the
   open segment. This is done in `commit_group` and in the lone-job path.
4. There is **no extra sync per commit**. The journal is already durable and still holds these
   frames. `Pending::flush` syncs the ship log before it truncates `txn.log`.
5. A failed ship write or sync poisons the tree, as a failed WAL write does. Reopen repairs.
6. The committed position is published in memory after step 3 and before the actor releases
   the replies.

Opening a writer, under the directory lock:

1. Replay the WALs and the journal as today, but keep the frames. Read the index position
   `(T, s)`.
2. Drop a torn tail of the ship log. Let its last entry be `(T', s')`.
3. If `T' = T` and `s' ≤ s`, append the missing entries from the journal frames, which name
   their own positions. If they do not reach from `s' + 1` to `s`, delete the ship log.
4. In any other case, such as a log ahead of a restored index, delete the ship log.
5. Sync, then checkpoint and truncate the journal.
6. Start timeline `T₂` with parent `(T, s)`, and commit one frame that only moves the position
   to `(T₂, s + 1)`.

Deleting the ship log is always safe. It costs each replica a new bootstrap.

### 6.4 On the wire

Two routes, off unless a token is configured, using the same bearer check as
`/admin/snapshot`:

| Request | Answer |
|---|---|
| `GET /admin/ship/head` | The committed position. Reads memory only, never queues behind the actor |
| `GET /admin/ship?timeline=T&after=S` | `200`: a segment header for each timeline crossed, followed by entries from `S + 1` in the format of §6.2. Waits for a bounded time when there is nothing new, then `204` |
| The same, `(T, S)` older than what is kept | `410`: bootstrap again |
| The same, `(T, S)` not on this writer's history | `409`: bootstrap again |

`(T, S)` is on the writer's history if `T` is current and `S ≤ head`, or if `T` is an ancestor
and `S ≤` the parent seq recorded by its child. This is PostgreSQL's timeline rule. It catches
a restored index, a writer started from an old volume copy, and a replica pointed at the wrong
writer. It does not catch a virtual machine whose **memory** was rolled back; stage 2 does.

The stream carries the whole index, private metadata and ACLs included. The client requires
TLS, except to a loopback address, and the token grants as much as a snapshot does.

### 6.5 Replica

**Bootstrap.** Take an online snapshot on the writer, copy its directory to the replica, and
start with `SOLID_SERVER_REPLICA_OF=<writer URL>`. The replica verifies the image, forks it
into its own data directory and reads its position from the quad. The first slice leaves the
copy to the operator.

**Apply.** For each batch of entries, in one barrier job in the replica's actor:

1. Check the checksum, that `seq` is the applied `seq + 1`, and that the frame's position
   pair agrees.
2. `begin_group`. For each frame: `commit_txn_ops`, then `redo_txn_op` for each operation,
   then `finish_txn`. Then `commit_group`.
3. Refresh the actor's side index (`refresh_version_member`) for the members touched.
4. Publish the applied position and wake waiting requests.

This adds one public core method, `apply_shipped(&[Entry])`. It reuses the journal, the redo
code and the group commit, so a replica crash is handled by today's recovery: the position
says where to resume. Replaying a frame twice is harmless, and the sequence check prevents
replaying out of order. Any failed check stops serving and starts a new bootstrap in a **new**
directory.

**Pinning.** The batch is applied while holding the write side of the lock that `/sparql`
already takes for reading (`ldp/handler.rs:306`). A SPARQL request therefore sees one state
from its access check to its last row. A plain `GET` needs no lock: its read plan revalidates
against the index, and bytes under a key never change. Apply waits for running queries, so a
replica must give each query a deadline shorter than the strict-mode wait. Moving long queries to `Graph::snapshot()`, which shares the data
and pins the directory lock, is a later improvement; a snapshot keeps its own directory alive
across a new bootstrap.

**Compaction.** Each side compacts when it likes. Frames name terms and graphs, never slots.

**Switched off on a replica:** every update through `SparqClient` (an error, not a skipped
call), append folding, reclaim, reconciler, history sweep, snapshots, webhook delivery and
subscription expiry.

### 6.6 What a replica may answer

| Request | Answer |
|---|---|
| `GET`, `HEAD`, `OPTIONS` on resources; SPARQL queries | Served, in the mode below |
| Any method that may write | `421 Misdirected Request`, before the body is read. The proxy should route by method |
| Subscriptions and notification channels | `421`; the writer serves them until task 6 of §12 |
| Admin routes | Not served, except health and readiness |

**Strict mode, the default.** When a request arrives, the replica asks for the writer's head
with a call that **starts after the arrival**. Requests that arrive while a call is in flight
share the next one. The replica waits until it has applied that position, then authenticates
and serves. This is Raft's read-index rule with one fixed leader. It gives C1, C2 and C4 to
unmodified clients. If the writer does not answer, or apply does not catch up in time, the
answer is `503` with `Retry-After`.

Strict mode takes query, serialization and body work off the writer. It does **not** keep
reads available when the writer is down.

**Bounded mode, opt-in.** The operator sets a maximum age. The replica remembers the local
monotonic time at which it **started** the last head call whose position it has applied; the
time since then is its age. No clock is compared with another machine's. Within the limit it
serves and adds:

- `Sparq-Index-Age`: whole seconds, rounded up;
- `Sparq-Index-Position`: an opaque token. The writer returns it too, after a write.

A client may send the token back as `Sparq-Min-Index-Position`; the replica then waits for
that position or answers `503`. Beyond the limit every read is `503` and readiness fails. In
this mode a **revoked reader may still be served until the age limit**, and a client without
the token may miss its own write. The mode must say so where it is configured. Response
headers never expose the raw counter, since it reveals the write activity of the whole server.
The headers are off in strict mode, where metrics and readiness report lag.

**Order of checks.** The position check comes **before** authentication. Authentication
consumes the DPoP `jti`. If the replica consumed it and then sent the request elsewhere, the
second instance would correctly reject it as a replay. After authentication the replica never
asks a proxy to retry; the client makes a new proof.

**DPoP.** A replica refuses to start without the shared replay store. The writer must use the
same store; the replica checks this through a value exchanged with the head call.

**Missing bytes.** If a blob is gone, the writer has moved on. The replica waits for progress
and reads its metadata again, using the retry that exists for this race. If its pointer has
not changed after the wait, it answers `503`. On the writer the same case stays an error,
because there it is a real inconsistency. It can never return the wrong bytes, because a key
is never reused.

### 6.7 Retention

- The ship log has a configured **size cap**. The oldest closed segments are deleted when it is
  exceeded. A replica that falls behind gets `410` and bootstraps again.
- The writer keeps no list of replicas in this slice, and never lets a slow one hold the log.
  PostgreSQL's experience with slots that fill the disk is the reason.
- Compaction and checkpoints do not affect the ship log, and it does not delay them beyond
  the sync in §6.3.
- A snapshot is usable for bootstrap while its position is at or after the oldest retained
  entry, minus one. Metrics report both, so an operator can see when to take a new one.

### 6.8 Tests

**Equivalence.** The oracle is the writer at the same position.

1. Random update histories, including inserts, deletes, `CLEAR`, `DROP`, `CREATE`, empty
   graphs, blank nodes, language tags, triple terms and updates that change nothing. After
   each entry, the replica's sorted N-Quads and set of empty graphs equal the writer's.
2. The same, with compaction, checkpoint and reopen inserted at random on each side, and with
   batches cut at random places.
3. HTTP level: for a random history of `PUT`, `POST`, `PATCH`, `DELETE` and ACL changes, compare
   status, body, `ETag`, `Link`, `WAC-Allow` and container listing for several agents.
4. A replica at its head restarted as a writer accepts the next history and still equals a
   writer that never moved.
5. With shipping off, the bytes of `txn.log`, `wal.log` and the base are the same as today.

**Writer faults**, using `crash.rs`, `fault.rs` and `io_fault`. After each, reopen and check that
the ship log ends at the index position, or was deleted, and that a replica converges:

6. Crash after the journal sync and before the ship write; at every byte of the ship write;
   before and after the ship sync; after the journal truncation; between opening a timeline and
   its first frame.
7. A ship write or sync that fails, then a client retry.
8. Every write that bypasses the journal is refused and changes nothing.
9. The index restored from a snapshot; the whole data directory replaced by an older copy; two
   writers opened from one copy. Replicas that are ahead must get `409`.

**Replica and feed faults:**

10. Crash at every fault point during apply. The reopened position matches the data.
11. Duplicated, reordered, missing, truncated, bit-flipped and wrong-timeline entries. None is
    applied and the replica stops serving.
12. `410` while a request waits; bootstrap again while a long query runs on the old directory.
13. The feed paused with the head route working, and the reverse. Strict mode answers `503`, and
    bounded mode stops at its limit, under a controlled clock.

**Guarantees:**

14. Write on the writer, then read on every replica, from concurrent clients, under injected
    apply delay. C1 and C2 hold in strict mode with no token. A mutant that reuses a head call
    started before the request arrived must fail this test.
15. Revoke, wait for the acknowledgement, then read on every replica: always refused in strict
    mode; refused after the limit in bounded mode.
16. One DPoP proof sent to the writer and a replica at once: exactly one is accepted. A `503`
    from the position check leaves the proof usable.
17. A blob reclaimed before the replica applies the commit: the answer is the new body or
    `503`, never the wrong body and never a `500`.
18. Reading a long append chain on a replica writes nothing.

## 7. Stage 2, automatic failover

**The shared log is the commit point.** For each group, the writer creates one object
`log/<seq of first entry>` with create-only semantics. Its content is the segment of §6.2, with
the lease epoch in the header. The writer releases replies only after the create succeeds.
A write to the local journal may happen in parallel, but on disagreement the shared log wins:
on reopen an instance applies what it lacks, and discards its index if it holds entries that
the log does not.

**The lease only decides who tries.** One object holds an epoch, an owner and a renewal
counter, and is changed only by ETag compare and swap. A candidate takes over after it has seen
the object unchanged for the lease time **on its own monotonic clock**. No expiry timestamp is
compared across machines. Release is a conditional put, not a delete, because some compatible
stores ignore conditions on delete.

**Taking over:**

1. Raise the epoch by compare and swap.
2. Read the log to its end. Create a fence entry, carrying the new epoch, in the next free
   slot. If the old writer took that slot first, read it and try the next.
3. Apply everything up to the fence. The candidate now holds every acknowledged write.
4. Start a timeline, begin a lifecycle epoch, and retire the encryption write keys.
5. Only now accept writes, answer head calls and start the reconciler.

**How each failure ends:**

| Failure | Result |
|---|---|
| Paused former writer resumes in a commit | Its slot is taken by the fence. The create fails, it answers no one, stops, and discards its state |
| Create times out | Read the slot. Own entry: committed. Another writer's: fenced. Empty: retry the same create. A late duplicate cannot overwrite |
| Paused former writer answers a read or a head call | It answers only while its lease is valid on its own clock, with a margin. This one rule needs clocks that run at **similar rates**. An operator who does not accept that can require a renewal per batch of head calls. The log never depends on it |
| Paused former writer deletes bytes | Every delete, the reconciler's included, must follow a fenced commit that marks the key as being reclaimed. A key is never reused, so a delete that arrives late removes only bytes that are already dead. This is also why no conditional delete is needed (#6330) |
| Upload for a new blob, then crash | An unreferenced blob, collected later as today |
| Log store unreachable | Writes stop. Strict reads stop when the lease runs out |
| Loss of the writer's disk | Bootstrap from the last snapshot and the log. Snapshots go to the object store, and log objects are deleted only when a published snapshot covers them |

**Requirement on the store:** create-only put, compare and swap on put, and strong reads after
writes. Startup runs a probe that races two creates and one stale swap, and refuses a store
that accepts the loser.

**Cost.** Every group waits for a remote write, so latency rises, larger groups form, and
requests grow with groups. This is why stage 2 is a separate mode. A quorum of log receivers
(option H, or Neon's form) would replace the object store behind the same interface.

**Extra tests:** a model of lease, log, two writers and a delete, explored over all
interleavings of a small history; the same steps run on the real code with a scripted store
that returns `409`, `412`, timeouts after success and delayed writes; a writer paused at every
step of commit, head call and reclaim; clocks that jump and run at different rates; and a
history checker for C1 to C5 while writers are killed.

## 8. Stage 3, one writer per pod

Take this step only when measurements show that one writer limits a deployment after stage 1
has moved the reads away. Every pod then has its own index directory, position, ship log and
lease, so stages 1 and 2 apply to each pod unchanged. New work: a routing table with an epoch
per pod, moving a pod (snapshot, tail, drain, switch the epoch), and rules for operations that
cross pods. A Solid resource, its container and its ACL are always in one pod, so C3, C4 and
C5 stay inside one partition. An LWS storage must not be split.

## 9. Which P2b items this unblocks

| P2b item (#7190) | Unblocked at | How |
|---|---|---|
| Shared DPoP replay | Stage 1 | Has a consumer: replicas that authenticate. The existing `redis-replay` store is enough; only the start checks are new |
| Cache invalidation | Stage 1 | **No message bus is needed.** The ACL and body caches are checked against the local index. The LWS in-memory registries refresh from applied frames |
| Notification fan-out | Stage 1, task 6 of §12 | Each instance derives events from the frames that it applies and sends them after apply, so C6 holds locally. Webhooks stay with the writer |
| Reconciler leader lease | Stage 2 | It is the writer lease, not a second one |
| Automatic failover, rolling upgrade without a drain | Stage 2 | §7 |
| Routing for several writers | Stage 3 | §8 |

So `sparq-lws-coord` does not need to be a general Redis coordination layer. Stage 1 uses the
replay store that exists, and stage 2 needs a lease and log over an object store.

This replaces two points of the older ADR for the LWS server: replicas come before pod
sharding, and the transport question is answered by shipping the journal instead of a
separate change format.

## 10. Out of scope

- Writes accepted by more than one instance for the same storage.
- Automatic or forced promotion in stage 1. A planned handover drains the writer (#7548),
  waits for the replica to reach the head, and then changes the roles. After an unplanned loss,
  the operator restores a snapshot, as today.
- LWS mode on replicas in the first slice. Some LWS operations are several commits under a
  lock in the process. A replica could show a state between them, so they must be listed first.
- Filesystem blob directories that are not shared, and replication of blob bytes.
- Point-in-time recovery (#918). The ship log and snapshots are the parts it needs, but its
  retention rules are different.
- Regions, encrypted segments and `sparq-server`.

## 11. Open questions

1. How much does the position quad add to a commit? Measure it before the format is fixed. The
   fallback is a new frame version.
2. Does `redo_txn_op` run inside a group for `Create` and `Drop` without further change? It was
   read, not tried. The group code buffers WAL bytes and the redo code goes through the same
   helpers, so it should.
3. How often does strict mode answer `503` for bytes that were reclaimed first? If this matters,
   take task 5 of §12 early.
4. Which object stores pass the startup probe of §7?

## 12. Follow-up tasks

Each is one pull request and can be reviewed alone. File them as issues when this record is
accepted.

| # | Crate | Task | Needs |
|---|---|---|---|
| 1 | `sparq-core` | `ship.rs`: position, segments, append between journal sync and checkpoint, repair on open, refusal of writes that bypass the journal, size cap. Behind a feature, off by default. Tests 5 to 9 | – |
| 2 | `sparq-core` | `apply_shipped`: checks, journal, redo, group. Tests 1, 2, 10, 11 | 1 |
| 3 | `sparq-lws-core` | Position pair in every actor commit, committed-position value, `/admin/ship` and `/admin/ship/head`, metrics | 1 |
| 4 | `sparq-lws-core` | Replica mode: bootstrap from a snapshot, pull loop, strict reads, refusal of writes, shared-replay start check, missing-bytes rule, folding off, deployment guide and `SKILL.md`. Tests 3, 4, 12 to 18, strict parts | 2, 3 |
| 5 | `sparq-lws-core` | Bounded mode, and reclaim that waits for a configured age or for replicas to pass the dropping commit | 4 |
| 6 | `sparq-lws-core` | Notifications from applied frames; list the multi-commit LWS operations, then replicas in LWS mode | 4 |
| 7 | `sparq-lws-blob-object` | Conditional put, conditional update and the startup probe, for the lease and log. Tested against a scripted store and one real compatible server | – |
| 8 | `sparq-lws-core` | A `begin_reclaim` commit before **every** byte deletion, the reconciler's included | – |
| 9 | `sparq-lws-core` | Stage 2: model first, then lease, fenced log, takeover and promotion | 4, 7, 8 |
| 10 | `sparq-bench` | Commit cost with shipping on, replica apply rate, strict read cost. Results go to the benchmark store, not to markdown | 4 |

Tasks 1 to 4 are the first useful slice.

## 13. Sources

All accessed 2026-12-24. Sources marked † were seen only as search excerpts.

- [s3][s3]: Amazon S3 API model, `PutObject` and `DeleteObject`
- [os][os]: `object_store` crate, conditional put
- [slate][slate]: SlateDB RFC 1, manifest and fencing
- [delta][delta]: Delta transaction log protocol
- [lites][lites]: Litestream S3 leaser
- [litefs][litefs]: LiteFS architecture
- [pgha][pgha]: PostgreSQL, high availability (documentation source)
- [pgtl][pgtl]: PostgreSQL, timelines (documentation source)
- [neon][neon]: Neon safekeeper protocol
- [raft][raft]: Ongaro and Ousterhout, "In Search of an Understandable Consensus Algorithm (Extended Version)", §8
- [etcd][etcd]: etcd, notes on the use of leases and locks
- [k8s][k8s]: Kubernetes leader election client
- [k8spv][k8spv]: Kubernetes, persistent volume access modes
- [turbo][turbo]: † turbopuffer architecture
- [rdfd][rdfd]: RDF Delta, patch logs
- [oxi][oxi]: Oxigraph changelog, removal of the secondary mode
- [gdb][gdb]: GraphDB Helm chart, cluster
- [star][star]: † Stardog high-availability cluster
- [nept][nept]: † Neptune clusters
- [virt][virt]: † Virtuoso RDF graph replication
- [rfc9110][rfc9110]: HTTP Semantics
- [rfc9449][rfc9449]: † DPoP, proof replay
- [solid][solid]: Solid Protocol
- [wac][wac]: Web Access Control
- [notif][notif]: Solid Notifications Protocol

[s3]: https://raw.githubusercontent.com/boto/botocore/develop/botocore/data/s3/2006-03-01/service-2.json
[os]: https://github.com/apache/arrow-rs-object-store/blob/main/src/lib.rs
[slate]: https://github.com/slatedb/slatedb/blob/main/rfcs/0001-manifest.md
[delta]: https://github.com/delta-io/delta/blob/master/PROTOCOL.md
[lites]: https://github.com/benbjohnson/litestream/blob/main/s3/leaser.go
[litefs]: https://github.com/superfly/litefs/blob/main/docs/ARCHITECTURE.md
[pgha]: https://github.com/postgres/postgres/blob/master/doc/src/sgml/high-availability.sgml
[pgtl]: https://github.com/postgres/postgres/blob/master/doc/src/sgml/backup.sgml
[neon]: https://github.com/neondatabase/neon/blob/main/docs/safekeeper-protocol.md
[raft]: https://raft.github.io/raft.pdf
[etcd]: https://github.com/etcd-io/website/blob/main/content/en/docs/v3.5/learning/why.md
[k8s]: https://github.com/kubernetes/client-go/blob/master/tools/leaderelection/leaderelection.go
[k8spv]: https://github.com/kubernetes/website/blob/main/content/en/docs/concepts/storage/persistent-volumes.md
[turbo]: https://turbopuffer.com/docs/architecture
[rdfd]: https://github.com/afs/rdf-delta/tree/main/docs
[oxi]: https://github.com/oxigraph/oxigraph/blob/main/CHANGELOG.md
[gdb]: https://github.com/Ontotext-AD/graphdb-helm
[star]: https://docs.stardog.com/high-availability-cluster/
[nept]: https://docs.aws.amazon.com/neptune/latest/userguide/feature-overview-db-clusters.html
[virt]: https://docs.openlinksw.com/virtuoso/rdfgraphreplication
[rfc9110]: https://www.rfc-editor.org/rfc/rfc9110.html
[rfc9449]: https://www.rfc-editor.org/rfc/rfc9449.html
[solid]: https://solidproject.org/TR/protocol
[wac]: https://solidproject.org/TR/wac
[notif]: https://solidproject.org/TR/notifications-protocol
