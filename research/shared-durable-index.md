<!-- sq-54zxy / #3212: design record. -->
# A shared durable index for N instances of the Solid/LWS server (sq-54zxy)

> **Status: DESIGN RECORD, partly built.** The first slice (§6.1 to §6.8) is built behind the
> `log-shipping` feature of `sparq-core` and `sparq-lws-core`, and so are the planned handover
> (§6.9), the snapshot download (§6.5) and the owner object (§6.10). Stages 2 and 3 (§7, §8) are not.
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
> Every statement about sparq was read from `main` at `bf7efbf1e`. Where this record and the
> code disagree, **the code wins and this record is the bug**. No timings, sizes or prices
> appear here; costs are described by what grows with what.

---

## 1. Decision

1. **Stage 1: one writer and read replicas fed by a retained copy of the journal.** Frames
   already written to `txn.log` are copied, unchanged, into a **ship log**. A replica starts
   from an online snapshot and applies the frames. By default a replica asks the writer for
   its published position before each answer, so it is never behind an acknowledged write.
2. **Stage 2: automatic failover through a lease and a shared, fenced log.** The commit point
   moves to a create-only object in an object store. The lease only chooses who tries to
   write. The log refuses the old writer, for ever, whatever is deleted from it later.
3. **Stage 3: partition writers by pod**, only if one writer is shown to be the limit.

The evidence supports the expected order, with three corrections:

- **Tokens and staleness bounds are not enough as the default.** Existing Solid clients do
  not send a position token, and a revoked reader must not be served by a lagging replica. So
  the default is a position check at the writer, and bounded staleness is opt-in (§6.7).
- **A lease alone does not make failover safe**, whatever its timing. The log must reject the
  old writer (§7).
- **Replaced bytes must outlive the replicas' use of them.** The writer deletes them right after
  the commit today. That can cost more than a lost tail at failover (§4.2), so stage 1 offers no
  unplanned promotion. It also breaks queries on a replica, so a delay before deletion is part of
  the first slice (§6.6).

## 2. What exists today

### 2.1 The index and its journal

- The server embeds one directory-backed `Graph`. One actor thread owns it (`actor_loop`,
  `crates/sparq-lws-core/src/store/embedded.rs`). The actor runs queued jobs as a group, and
  withholds **every** reply, reads included, until the group is on disk.
- An update is evaluated on a fork, resolved to a flat list of `TxnOp`s and journaled as one
  frame (`apply_effects_checked`, `crates/sparq-engine/src/update.rs`). `CLEAR` and `DROP` are
  resolved to the triples they remove, so replaying a frame evaluates nothing.
- A frame is `WTX2` magic, record count, body length, body, checksum, `DONE` marker
  (`TxnJournal`, `crates/sparq-core/src/lib.rs`). Records name graphs and terms by value. They
  hold no dictionary id and no slot number, so a frame means the same thing on another machine
  and after a compaction. Blank node labels are stored as written.
- A frame holds **no** sequence number, store identity or writer identity.
- `commit_group` appends the group's frames, syncs once, writes the per-graph WAL bytes, and
  then may checkpoint (`crates/sparq-core/src/group.rs`). A lone job uses the immediate path
  with the same order.
- A checkpoint syncs the WALs, publishes the manifests, then **truncates `txn.log`**
  (`Pending::flush`, `crates/sparq-core/src/checkpoint.rs`). The journal is a recovery record,
  not a log that a follower can read later.
- Reopen replays the WALs, then the retained journal, through `redo_txn_op`, which is
  idempotent.
- Compaction checkpoints, writes a new base next to the old one and swaps directories. Slot
  numbers may change.
- Some core methods write to `wal.log` without a journal frame. The LWS actor uses only the
  journaled path.
- The directory lock is a local file lock held for the life of the handle and of its snapshots
  (`crates/sparq-core/src/dir_lock.rs`). `open_read_only` takes it shared, so a second process
  cannot follow a live directory. It is not a lock between hosts.

### 2.2 The server around it

| Part | Today | Consequence for N instances |
|---|---|---|
| Solid write preconditions | Read metadata, check, then write, as separate actor jobs under a lock in the process (`ldp/handler.rs`) | Two processes cannot both accept writes without moving the check into the commit |
| LWS mode | Per-resource locks in the process, plus journaled intents | Same |
| Blob plane | Bytes first under a new random key, then the index commit; the object backend is shared, the filesystem one is not | Bytes under a key never change. Replicas need the object backend: opening the filesystem one clears its `tmp/`, which would break the writer's uploads |
| Blob reclaim | Right after the commit: a marker commit, the delete, and a commit that withdraws the marker (`reclaim_blob`, `store/mod.rs`) | An index that is behind can name bytes that are gone |
| `/sparql` | Reads every readable RDF body while it holds a lock that LDP writes also take (`sparql_endpoint.rs`; both exist only with the `sparql-endpoint` feature). It leaves out a graph whose bytes cannot be read | The lock does not reach the writer's host, so a rewrite there could remove a graph from a `200` |
| Reconciler | Deletes unreferenced bytes, judged by upload time, not by when they were dropped (`store/reconcile.rs`) | Only the writer may run it, only from an index that is current, and not ahead of a reclaim that waits |
| Reads that write | A read may fold a long append chain (`maybe_fold_appends`) | A replica must switch this off |
| ACL and body caches | Checked against the index on use (`acl_cache.rs`, `body_cache.rs`) | Correct on a replica, relative to its own index. No invalidation messages needed |
| Verified-token cache | Per instance, with an expiry | Unchanged |
| DPoP `jti` replay | In memory by default; shared through the `redis-replay` feature, which fails closed | Must be shared once two instances accept authenticated requests |
| DPoP session keys | In memory, never stored | A session is valid on one instance; elsewhere the client repeats the full proof |
| Notifications | Subscribers held in memory; WAC rechecked per frame | Only changes seen by that instance are delivered |
| LWS grants, subscriptions | Loaded at start, then kept in memory | A replica must refresh them from applied frames |
| ODRL policy gate | Attached to the handler, outside the index | Not covered by the index position |
| Encryption key records | Seal counts reserved in the index | An index promoted without a clean handover must retire its write keys, as restore does (`retire_write_keys`) |
| Snapshot | A barrier job compacts and copies the index, lists the blob keys, publishes by rename and pins the blobs (`store/embedded/snapshot.rs`). The pins are read from `<data>/snapshots` at start | This is the bootstrap image for a replica. A writer without that directory would delete bytes that only a snapshot names (§6.9) |
| Directory format | `format.json` names the blob URL and whether bodies are encrypted, and can change at a restart; the store marker in the index directory names a role, and a build refuses a role that it does not know | A copied directory is a complete, writable store that points at the same blobs. A change of `format.json` is in no frame |
| Remote index mode | N servers may use one `sparq-server` over HTTP, with a writer-epoch record in each update (`store/sparql.rs`) | Fencing by a checked epoch already has a precedent here. The index server is still one process |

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
| C4 | Authorization | A request that arrives after an ACL change is acknowledged is judged by that ACL or a later one, on every instance. Losing the ability to check means refusal. Policy kept outside the index is not covered | [WAC][wac] effective ACL; today's behaviour |
| C5 | Containment | A resource, its containment triple and any parents created for it appear and disappear together | [Solid Protocol][solid] §5.3, §5.4 |
| C6 | Notifications | An event is sent only after its commit is durable. A reader who follows an event finds at least that state. Lost events are allowed; the client reads again on reconnect. WAC is checked per frame against state that meets C4 | [Solid Notifications][notif]; `notifications/mod.rs` |
| C7 | DPoP replay | One `jti` is accepted at most once **across all instances** inside its window. If the shared store does not answer, the request is refused | Today's behaviour on one instance, and of `redis-replay`. Stricter than [RFC 9449 §11.1][rfc9449], where servers "can store" the `jti` per target URI and which says that this may not be feasible for several servers |
| C8 | Bytes and index agree | A served body matches the ETag and content type sent with it. Bytes that a reader may still need, or that an index open to promotion names, are not deleted. If they are gone all the same, the request is refused: no wrong body, and no answer with a part missing | `store/mod.rs` |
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
| Clocks | Which decisions compare clocks of different machines, or assume that a clock keeps running at a steady rate? It may stop while a machine is suspended |
| Retention | Does deleting old log entries or bytes undo a guarantee that rested on their presence? |
| Writes outside the protocol | What if a commit is made with replication off, or by an older build? |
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
| **D. One writer, log-shipped replicas** | Yes with the position check | Yes: one writer | C8 by a delay before deletion, and refusal; C9 unchanged until stage 2 | **Stage 1** |
| **E. D plus a lease, with no fence at the log** | A paused writer may answer or commit | Broken by a paused writer | Loses the tail, and §4.2 | **Reject** |
| **F. D plus a lease and a fenced shared log** | Yes | Yes | No acknowledged write lost | **Stage 2** |
| **G. The whole index on an object store** | Yes, single writer | Yes | Yes | **Reject for now.** It replaces the mmap base, the WALs and the manifests. F gets the same durability from the journal alone |
| **H. Raft among index nodes** | Yes, with read-index | Yes | Yes | **Defer.** Needs three nodes, membership, elections and snapshots. The best choice if there is no object store with conditional writes. The entry format in §6 could be its payload |
| **I. A writer per pod** | Per pod | Per pod | As F | **Stage 3**, on top of F |

### 5.3 Failure modes of the realistic options

| Failure | D, stage 1 | E, lease only | F, stage 2 | H, Raft |
|---|---|---|---|---|
| Split brain | No second writer is elected, and a replica directory refuses to open as one. Two copies of the writer's own directory: the older one ends soon, see below | **Both commit** | Each slot has one winner, and the slot that ends an epoch is never freed | Majority vote |
| Paused former writer | Not replaced while it lives, so it is just slow; replicas in the default mode wait, then refuse | **May commit and delete** | Loses its next create and stops; deletes follow a commit in the log | Term check |
| Partial upload | Entry checksum; torn tail dropped and rebuilt from the journal | Same | An object is visible whole or not at all. Unknown outcome: read the slot back | Log matching |
| Clocks | A wrong clock costs refusals, never a wrong answer. Bounded mode measures age on one clock | **Safety depends on them** | Affect how soon failover happens. Reads at the old writer only if the operator opts out of the lease check | Only with lease reads |
| Lease lost in a commit | Not applicable | **Undefined** | The slot has one winner; the loser discards its state | Resolved by the next leader |
| Loss window | A lost host loses its unshipped tail; no automatic promotion | **Tail, and §4.2** | None for acknowledged writes | None with a majority |
| Rolled-back disk | New timeline; replicas ahead of the branch start again | Not detected | The shared log is ahead, so the writer catches up first | Can break the vote if state is lost |
| Writes outside the protocol | The directory's role refuses them or ends the history | Not detected | As D, and the shared log decides | As the log |
| Storage | One index per replica, one capped log, one shared copy of the blobs, replaced bytes for the reclaim delay | Same | Plus the shared log, and one small object per writer start for ever. Requests grow with **commit groups**, not with writes | One index and log per node |

**Two writers on one blob store lose acknowledged data.** In stage 1 this takes a byte copy of the
writer's directory, or a volume detached by force while its writer still runs. Replicas refuse to
cross between the two histories, but the blobs are shared, and each writer deletes bytes that only
the other names. A replica cannot tell a replaced writer from a slow one before it has seen the new
timeline. So stage 1 requires that the old writer is known to be stopped before its volume moves.
The owner object of task 11 (§6.10) stops the older of the two soon after; only stage 2
removes the case.

## 6. Stage 1, the first slice

Scope: Solid mode, embedded index, object blob backend, one writer named in the configuration,
strict reads. The slice is shipping, the feed and read replicas. A replica never becomes the
writer by itself; an operator can move the writer to one (§6.9). A shipping writer and a replica refuse to
start on the filesystem blob backend. A `file:` blob URL is only for tests on one host.

### 6.1 Position and history

A position is `(timeline, seq)`.

- `timeline` is a random 128-bit value made **each time a writer opens the index**.
- `seq` is a 64-bit counter that rises by one per journal frame. It continues in a timeline
  that has a parent, and starts at one in a timeline that has none.

Both the position and the history of timelines live **inside the index**, in a reserved graph:

```text
GRAPH <urn:x-sparq:position> {
  <urn:x-sparq:position> <urn:x-sparq:position#at>     "<timeline>.<seq>" ;
                         <urn:x-sparq:position#branch> "<timeline> <parent timeline>.<parent seq>" .
}
```

`sparq-core` maintains it. While shipping is on, `commit_txn_ops_checked` adds two records to
each frame, a delete of the old position and an insert of the next, and the call that ends the
transaction applies them. No caller has to remember, and:

- a frame names the state it applies to and the state it produces, with no change to `WTX2`;
- a snapshot carries its position and history with no extra file;
- a replica's applied position changes atomically with the data;
- after a crash, the index says exactly which frame came last.

Only an update without any operation writes no frame and takes no position. One that inserts a
triple already there still writes a frame, as today, and takes one. A frame refused before it is
written leaves the position as it was, so no number is ever skipped. An update that names the
reserved graph is refused, which includes `DROP ALL`.

A timeline has one `#branch` record: the position at which it left its parent, or no parent.
The opening frame of a timeline adds it, and drops the oldest records above a fixed number.
Given a state's position and records, any other position is one of three things:

| Position `(T, S)` | Answer |
|---|---|
| `T` is the current timeline and `S` ≤ the current `seq`, or `T` is an ancestor and `S` ≤ the `seq` at which its child left it | **Included** in this state |
| `T` is the current timeline and `S` is larger | **Not yet** included |
| Anything else | **Not on this history**, as far as this state knows |

This is PostgreSQL's timeline rule. Two positions are never compared by `seq` alone. The feed,
strict reads and client tokens all use this one function.

Alternatives rejected: a `WTX3` frame with header fields (the position would still be missing
from snapshots); a position file next to the index (two files that must agree after a crash);
the history in the ship log only (it is lost when old segments are deleted).

### 6.2 What a directory may be used for

The rule above is only true if **every** commit moves the position. A commit made with shipping
off, or by an older build, would change the data and leave the position, and a replica at that
position would never learn of it. A replica directory is also a complete store that points at
the writer's blobs; opened as a writer, it would delete those that it does not know. So the
index directory records its role in the store marker that `sparq-core` already writes
(`sparq-store`):

| Marker | Meaning | Who may open it for writing |
|---|---|---|
| `root` | As today. A position in it means nothing | Anyone, older builds included |
| `root-writer` | Every commit carries a position | Only a writer with shipping on |
| `root-replica` | Changed only by shipped frames | Only a replica |
| `root-image` | A snapshot taken while shipping was on | Nobody. It can be read, restored, or made into a replica |

A build that does not know a marker already refuses the directory (`read_marker`), as it does
for `child-wal`. Compaction keeps the marker. Anything that replaces the content, such as
`restore_in_place` or a save over the directory, writes `root`.

**Every change of role:**

| Event | What happens | Replicas |
|---|---|---|
| Shipping turned on for `root` | Delete the ship log. Commit an opening frame that drops the reserved graph and starts a timeline **with no parent**. Then write `root-writer`. In that order: a crash in between leaves `root`, and the next start does it again | `409`, start from a new snapshot |
| Writer restarted | Repair the ship log (§6.3), then start a timeline whose parent is the index position | Continue. `410` if a damaged log lost their next entry |
| Encryption turned on at a restart | `format.json` changes; no frame says so | Not ready until they run with the same setting (§6.7) |
| Started with shipping off | `root` is written before the first commit | Not ready. If shipping is turned on again, `409` |
| Return to an older build | Start this build once with shipping off, wait until the reclaim queue is empty (§6.6), stop it, start the older build and take a new snapshot. Without the first step the older build refuses the directory. It never clears a reclaim marker left in Solid mode, and cannot restore a `root-image` | As above |
| Snapshot restored | `root`. This also covers an encrypted restore, which changes key records and so produces a state that the snapshot's position does not name | `409` |
| Older copy of the whole data directory put back | **Not a way to recover; restore a snapshot.** It opens, with its position as the parent. But it may name bytes deleted since, and its seal counts are behind, so an encrypted store must not write before its write keys are retired. Only `restore-snapshot` does that | Those ahead of it get `409`; the others continue |
| Planned handover | §6.9 | Those named continue, retention apart |
| Upgrade | Replicas first. A replica stops at a frame format that it does not know | Continue |

The opening frame without a parent is never put in the ship log, and it has no delete record
that a replica could match against its own position.

### 6.3 Ship log

Directory `<data>/ship/`, beside `<data>/index/`, so compaction never moves it. Files are
`<first seq, 20 digits>.seg`. Integers are little-endian, as in the journal.

```text
segment header
  magic            8 bytes   "SPQSHIP1"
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
prefix of the log is a state that the writer passed through. The checksums detect damage, not
tampering; the transport must provide authenticity (§6.4).

**Writing.**

1. The journal is appended and synced, as today.
2. The entries are appended to the open segment, before `checkpoint_if_due`. This is done where
   a transaction ends: `commit_group`, `finish_txn` outside a group, and `clear_txn`.
3. The rest of the commit runs, a checkpoint included.
4. The **published position** moves, in memory, with the byte offset of its entry. Only then
   does the actor release the replies.

There is **no extra sync per commit**. The journal is already durable and still holds these
frames. `Pending::flush` syncs the ship log before it truncates `txn.log`. A segment is synced
when it is closed, and the directory is synced when a segment is created.

A failed ship write or sync poisons the tree, as a failed WAL write does. Writes that bypass
the journal are refused before they change anything, at the point where each of them finds that
no journaled transaction is being applied (`materializing()`): `apply_delta`, `ensure_named`,
`drop_named_durable`, `drop_all_named_durable`, and the clears that call them. The gate `begin_durable_write` is too
early for this: journaled commits and compaction pass it too.

**Repair at open**, under the directory lock, for a `root-writer` directory:

1. Replay the WALs and the journal as today. Read the index position `P`. Keep the journal's
   **tail**: the longest run of frames at its end in which each applies to the state that the
   one before it produced. A frame that names no old position, such as an opening frame
   without a parent, is never in the tail.
2. Read the ship log from its first segment. Cut it at the first entry that is torn, has a bad
   checksum, or does not have the `seq` after the previous entry, **across segments as well as
   within one**. Remove a last segment that has no whole entry; the next one may need its name.
3. If the last entry left produces `P`, the log is complete. If a frame of the tail applies to
   the state that this entry produces, append that frame and all that follow. A crash can only
   damage entries written since the last checkpoint, and the journal still has those.
4. Otherwise, and when the log is empty, start it again with the tail. That is always safe:
   replicas at a state that the new log starts from or passes continue, the others get `410`.
5. Sync, checkpoint, and commit the opening frame of the new timeline.

**Retention.** The log has a configured **size cap**. The oldest closed segments are deleted
when it is exceeded. The writer keeps no list of replicas, and never lets a slow one hold the
log; PostgreSQL's experience with slots that fill the disk is the reason. A snapshot is usable
for bootstrap while its position is at or after the oldest retained entry, minus one. Metrics
report both, so an operator can size the cap to outlast a bootstrap.

### 6.4 On the wire

Three routes, off unless their own token is configured, with the bearer check of `/admin/snapshot`.
Like that route they take only `POST`, with the parameters in the body, so a resource at either
path can still be read:

| Request | Answer |
|---|---|
| `POST /admin/ship/head` | The published position, the store fingerprint and a value from the DPoP replay store (§6.7), and the reclaim delay (§6.6). Reads memory only, never queues behind the actor |
| `POST /admin/ship`, timeline `T`, after `S` | `200`: entries from `S + 1`, in the format of §6.3. Waits for a bounded time when there is nothing new, then `204` |
| The same, `(T, S)` older than what is kept | `410` |
| The same, `(T, S)` not on this writer's history | `409` |
| `POST /admin/ship/image`, a snapshot's timestamp and a byte offset | `200`: that snapshot as one stream, from the offset on. `410` when it is not there or the log no longer continues it |

The feed **never returns an entry after the published position**, and reads no byte after its
offset. An entry is in the file before the commit has finished, and a checkpoint can delay or
fail the rest. Without this limit one replica could serve a state that the head route denies,
and the same client's next read elsewhere would go back.

The feed carries the whole index, private metadata and ACLs included. So its token must differ
from the snapshot token, which only starts a snapshot and returns a timestamp; start-up refuses
two equal tokens. The client requires
TLS, except to a loopback address.

What the history check does not catch is a virtual machine whose **memory** was rolled back.
Stage 2 does.

### 6.5 Replica

**Bootstrap.** Take an online snapshot on the writer. A replica that starts without an index
downloads the newest one, or a command takes a copy made by hand. Either verifies the image and
saves a fork of it into the replica's data directory. The role `root-replica` is the first file
written there, as `claim_store` does for `root`, so an interrupted copy is never a directory that a
writer may open. After a download the finished index is renamed into place, so an interrupted
start begins again. Start the replica with `SOLID_SERVER_REPLICA_OF=<writer URL>`; without that
setting it refuses to start. When it gets `409`, or a check fails, it **stops serving, reports not
ready with the reason, and keeps its directory**.

**Download.** The feed token already grants the whole index, so the route needs no other one. It
only sends published snapshots that the log still continues. It never takes one, because that costs
the writer a compaction, so an operator has to schedule them. An index can have a directory for
each resource, and one request per file would be slow, so the image is one stream: names, sizes,
bytes and a checksum per file, in a fixed order. A published snapshot never changes, so an
interrupted download goes on at its last byte. The replica accepts only names that stay inside a
snapshot directory.

**Too far behind (`410`).** The running replica downloads the newest image and puts it in place of
its content in one actor job, with the crash-safe swap that a compaction uses. The actor, the
router and every cache go on, as after an entry that changes a lot. Before the swap the core checks
that the image's history includes the replica's own position. The replica then loses nothing. If
not, the writer may have lost commits, for example by a restore, and only an operator may discard
what is left of them. So `409` never starts a download. Rejected: a new directory and a new router
inside the process, which would have to move open requests, locks and caches for the same result.

**Apply.** For each batch of entries:

1. Check the checksums, and that the first frame applies to exactly the replica's own position
   and each later one to the state before it. This one check finds gaps, repeats, reordering,
   and a writer with another history.
2. With the `sparql-endpoint` feature, take the write side of the lock that `/sparql` holds for
   reading (`sparql_snapshot`), **before** queueing the actor job. Taken inside the job it
   would deadlock with a query that holds the lock and waits for the actor.
3. In one barrier job: `begin_group`; for each frame `commit_txn_ops`, `redo_txn_op` for each
   operation, `finish_txn`; then `commit_group`. Refresh the actor's side index
   (`refresh_version_member`) for the members touched.
4. Publish the applied position and wake waiting requests.

This adds one public core method, `apply_shipped`. It reuses the journal, the redo code and the
group commit, so a replica crash is handled by today's recovery: the position says where to
resume.

A SPARQL request therefore sees one state from its access check to its last row. A plain `GET`
needs no lock: its read plan revalidates against the index, and bytes under a key never change.
Apply waits for running queries, and the lock lets no new query pass a waiting writer. So a
replica gives each query, dataset assembly included, a **deadline** shorter than the strict
wait; today the endpoint has none. Pinning a `Graph::snapshot()` per query is a later
improvement.

**Compaction.** Each side compacts when it likes. Frames name terms and graphs, never slots.

**Switched off on a replica:** every update through `SparqClient` (an error, not a skipped
call), append folding, reclaim, reconciler, history sweep, snapshots, `restore-snapshot`,
webhook delivery, subscription expiry, and start-up writes (the seed flags, and in LWS mode the
recovery of intents, holds and reclaims).

### 6.6 Bytes wait before they are deleted

Today the writer deletes replaced bytes right after the commit. One process can do that,
because an LDP write waits for running queries. A replica's queries do not hold up the writer,
and a query reads **every** readable body in the storage. A rewrite of any body not yet read
would break it. Waiting for the next frame does not help, since that frame waits for the query.
So this comes before replica mode, not after it.

`begin_reclaim` already commits a marker that names the key, and no record can name the key
again after that. Every deletion now goes through one queue: marker commit, **wait for the
reclaim delay**, check snapshot pins, delete, withdraw the marker. This includes failed writes,
folds, history, and the **reconciler**, which judges by upload time and would delete an old body
the moment it is replaced. At start, markers found in the index join the queue and wait from
that moment. Solid mode has no such start-up pass today (`finish_reclaims` runs only in LWS mode).

The delay is zero with shipping off, so deletion then happens when it does today. With shipping
on, it must be longer than the strict wait plus the query deadline. A strict read uses a state
at or after the head at its arrival, so bytes that it needs are dropped later than that, and
deleted later still by the delay. The head answer carries the delay, and a replica whose own
limits do not fit is not ready.

The delay uses the clocks of two machines, but safety does not depend on it. **Bytes that are
missing on a replica refuse the request; they never change its answer.** Under an unchanged
pointer, `read_at` and `read_through` return `ResourceChanged` on a replica, where the writer
reports an inconsistency. A `GET` then retries and ends in `503`, and `/sparql` answers `503`
instead of leaving out a graph. ACL bodies take the same path, so a missing ACL is never read
as a denial inside a `200`.

Today `/sparql` also leaves out a graph after any **other** storage error on a body or an ACL, such
as a short failure of the object store. Task 6 makes that a `503` too, on every instance.

### 6.7 What a replica may answer

| Request | Answer |
|---|---|
| `GET`, `HEAD`, `OPTIONS` on resources; SPARQL queries | Served, in the mode below |
| Any method that may write | `421 Misdirected Request`, before the body is read. The proxy should route by method |
| Subscriptions and notification channels | `421`; the writer serves them until task 10 of §12 |
| Admin routes | Not served, except health and readiness |

**Strict mode, the default.** When a request arrives, the replica asks for the writer's head
with a call that **starts after the arrival**. Requests that arrive while a call is in flight
share the next one. Then:

| The head is | The replica |
|---|---|
| On the replica's own timeline, and included | Authenticates and serves |
| On its own timeline, not yet included, or on a timeline it does not know | Waits for the feed. A writer restarted from other data answers the feed with `409`, and the replica stops |
| On an **ancestor** of its timeline | Asks again. The answer came from a writer that has been replaced |

This is Raft's read-index rule with one fixed leader. It gives C1, C2 and C4 to unmodified
clients. If the writer does not answer, or apply does not catch up within a limit (the **strict
wait**), the answer is `503` with `Retry-After`. Strict mode takes query, serialization and
body work off the writer. It does **not** keep reads available when the writer is down.

**Bounded mode, opt-in, not in the first slice.** The operator sets a maximum age. The replica
remembers when it **started** the last head call that answered on the replica's own timeline
with a position that its state includes; the time since then is its age. An answer on an
ancestor timeline does not count, as in strict mode. The reclaim delay must exceed the maximum
age plus the query deadline. Within the limit it serves and adds:

- `Sparq-Index-Age`: whole seconds, rounded up;
- `Sparq-Index-Position`: a sealed token. The writer returns it too, after a write. It does not
  show the counter, which would reveal the write activity of the whole server.

A client may send the token back as `Sparq-Min-Index-Position`. If the state includes it, the
replica serves. If not, it waits, then answers `503`. If the token is still not on the history
of a state that includes a head fetched after the request arrived, the write was lost to a
restore or is older than the history kept. No wait can help, so the answer is `409`, and the
client drops the token.

Beyond the age limit every read is `503` and readiness fails. In this mode a **revoked reader
may still be served until the age limit**, and a client without the token may miss its own
write. The mode must say so where it is configured.

The age compares no clocks of two machines, but it does need a clock that keeps running, and
one may stop while a machine is suspended. The replica takes the **larger** of the monotonic and
the wall-clock difference; a wall clock that jumps ahead only causes refusals. A pause that
neither clock shows is not covered, and the configuration text says so. Strict mode does not
measure age.

**Order of checks.** The position check comes **before** authentication. Authentication
consumes the DPoP `jti`. If the replica consumed it and then sent the request elsewhere, the
second instance would correctly reject it as a replay. After authentication the replica never
asks a proxy to retry; the client makes a new proof.

**Shared or refused.** A replica refuses to start without the shared DPoP replay store, and
checks through the value in the head answer that the writer uses the same one. It also refuses
to start with an ODRL gate attached: that policy lives outside the index, so C4 would not cover
it.

Every head answer carries a **store fingerprint**: a hash over the values in `format.json` (blob
backend, URL and encryption) and the settings that decide how a record is read (base URL,
protocol mode, encryption pod scope). If it differs from the replica's own, the replica serves
nothing and is not ready. Otherwise a writer restarted with encryption would make a replica
without keys send ciphertext as a `200`, since the frames apply cleanly. As a second barrier, a
blob store without a decoder refuses an encrypted key, pooled (`$pool$e1-`) or not, as told by the
key parser, instead of returning its bytes. Settings for
authentication and authorization are not in the fingerprint; the deployment guide must list the
ones that have to be equal.

### 6.8 Tests

**Directory and ship log** (`sparq-core`, tasks 1 and 2), using `crash.rs`, `fault.rs` and
`io_fault`:

1. Each marker against each way to open, save, restore and compact. A build without the feature
   refuses all but `root`.
2. **Ship, commit with shipping off, ship again.** A replica at the position before the gap
   must get `409`. The same with a restore, an encrypted restore, and a crash at each step of
   turning on.
3. With shipping never turned on, the bytes of `txn.log`, `wal.log` and the base are the same
   as today.
4. Refused frames, empty updates, updates that restate what is there, and groups that mix them.
   No `seq` is skipped or repeated, and only an empty update takes none.
5. Each entry point of §6.3 that bypasses the journal is refused and changes nothing. Journaled
   commits, compaction and vacuum still work.
6. Crash at each step of §6.3, at every byte of the ship write, between opening a timeline and
   its first entry, with an empty ship log, and with **a hole in a closed segment while the next
   one is intact**. After reopening, the log is empty or ends at the index position, and a
   replica at the last published position can continue.
7. A ship write or sync that fails, then a client retry.
8. A checkpoint stalled between the ship write and publication, and one that fails there. The
   feed never returns that entry before the head shows it.
9. The whole data directory replaced by an older copy, and two writers opened from one copy.
   Replicas that are ahead get `409`.

**Apply** (`sparq-core`, task 3). The oracle is the writer at the same position.

10. Random update histories, including inserts, deletes, `CLEAR`, `DROP`, `CREATE`, empty
    graphs, blank nodes, language tags and triple terms. After each entry, the replica's sorted
    N-Quads and set of empty graphs equal the writer's.
11. The same, with compaction, checkpoint and reopen inserted at random on each side, and with
    batches cut at random places.
12. Crash at every fault point during apply. The reopened position matches the data.
13. Duplicated, reordered, missing, truncated, bit-flipped and foreign entries. None is
    applied.
14. A bootstrap stopped at every step. No writer, of this build or an older one, opens what is
    left. A running replica stopped at every step of moving to a newer image reopens with its old
    state or the new one. An image without the replica's position is refused.

**Reclaim** (`sparq-lws-core`, task 4):

15. Every path that deletes bytes, the reconciler included, against a controlled clock: no
    delete before the delay, none lost across a restart, none of a pinned key. With a delay of
    zero, no change except the new start-up pass in Solid mode.

**Server** (`sparq-lws-core`, tasks 5 and 6):

16. For a random history of `PUT`, `POST`, `PATCH`, `DELETE` and ACL changes, compare status,
    body, `ETag`, `Link`, `WAC-Allow` and container listing for several agents.
17. Write on the writer, then read on every replica, from concurrent clients, under injected
    apply delay. C1 and C2 hold with no token. A mutant that reuses a head call started before
    the request arrived must fail this test.
18. Revoke, wait for the acknowledgement, then read on every replica: always refused.
19. The writer restored to an earlier state with a **lower** `seq` while the feed is stalled
    and the head route works. The replica answers `503`, never from the abandoned history. The
    same with a head answer from a writer that was replaced.
20. The feed paused with the head route working, and the reverse: `503`. `409` and `410`: not
    ready, directory kept.
21. A blob deleted too early, for a body, an ACL and one insert of an append chain, read by
    `GET` and by `/sparql`: the right answer or `503`, never a missing graph, a wrong body or a
    `500`. For `/sparql`, the same with one failed read, also on the writer.
22. A query that overlaps many rewrites completes, and apply continues after its deadline.
23. One DPoP proof sent to the writer and a replica at once: exactly one is accepted. A `503`
    from the position check leaves the proof usable.
24. A replica writes nothing of its own: a long append chain is read, each start-up flag is
    set, and the frames equal the writer's.
25. The writer restarted with encryption while a replica has no keys, then new and old bodies read
    on the replica: not ready, never ciphertext. A store without a decoder refuses an `e1-` key
    and a `$pool$e1-` key. Equal feed and snapshot tokens fail start-up. The filesystem blob backend is refused on a shipping writer and on a replica.

**Model.** A throwaway state explorer ran §6.2 to §6.5, §6.9 and strict reads with one writer and
two replicas, in every order of steps up to a fixed depth. That is a bounded search, not a proof.
Journal, ship and publish are separate steps with crashes between them, and a power loss drops
the unsynced log or only its first entry. It covers shipping on and off, an older build, restore,
an older directory copy, retention and two handovers. It checked that:

- equal positions mean equal content, and no replica holds an entry that the head does not include;
- a strict read has every write acknowledged and every state served before it arrived, except
  writes that the operator discarded by a restore;
- no promotion loses an acknowledged write, and no named replica starts again after a handover while
  the new writer keeps the entries after `P`.

It found one error in this record, now fixed in step 4 of the repair. Each of these produced a
violation: no marker, a marker kept through a restore or written before the opening frame, an
opening frame that names the old position, no contiguity check, no feed limit, a head call from
before the request, a read that does not wait, promotion at any position, and a handover that
waits for one of two replicas. **Not modelled:** blobs, snapshot lists, the reclaim delay, the
fingerprint, clocks, several entries published at once, a crash inside one apply (taken as
atomic, as the group commit provides), and an old writer that still runs.

### 6.9 Planned handover

Built. A replica at the published position can take over, but two things are not in its index.

**Snapshot pins.** The writer knows from its own `snapshots/` directory which bytes a retained
snapshot needs. A new writer without them would delete those bytes, and the snapshots could never
be restored. So the pins are where any writer can read them. Every writer
on the object backend, shipping or not, stores the checksummed key list of a snapshot as
`pins/<id>` in the blob store, which the blob listing already passes over, **before** the snapshot
is published. At start it stores the lists that its local snapshots still lack, then pins every
list found there. If it cannot read them all it refuses to start. Only `forget-snapshot <id>`
removes a list. It runs on the stopped writer, under the index lock, after the snapshot directory is
moved away. It is also how to remove the list of a snapshot that failed after the list was stored. It
refuses a `root-replica` directory, so no list goes between a handover and `promote`. The directories stay on the old host; to restore one on the new host, copy it there. An older build
reads only its own directory, so copy all of them before a return to one.

**The other replicas.** The new writer has no ship log, so its first entry applies to the published
position, and a replica behind that gets `410`. So the operator names those that must survive.

1. `POST /admin/handover` on the writer, with the drain token, the names and a time limit. It is
   a route and not a command, because the running writer does the work, like `/admin/drain`. Refuse
   new changes and finish running ones, then wait for a snapshot that is being written. Reads, the
   feed and `/readyz` go on, so the feed is served outside the gate that refuses changes.
2. Wait until each named replica has asked the feed for entries after the **newest** position `P`;
   the request carries its name in a header, because older writers refuse unknown fields in the body.
   A replica asks only after its last apply is durable. Background work may still commit, and a
   replica then takes several entries at once, so a wait for the first `P` might never end. If the
   time limit passes, **accept changes again** and report who is missing. A second setting goes on
   without them, unless none is there; they then start from a new snapshot.
3. The index actor checks that the last commit is still `P`; if not, step 2 is repeated. Every
   retained snapshot must have its list. A failure accepts changes again. Then record the
   **handover token** beside the index, mark the directory `root-replica`, refuse every later commit
   in this process, answer with the token and exit without a compaction. The token is `P`, the
   number of the writer's claim (§6.10) and a digest of all lists. Before the marker, the record means nothing and the directory is still the
   writer. After it, `handover-token` prints the token again.
4. `promote --at <token>` on one stopped replica. It refuses unless its position is `P`, the
   lists that it reads have that digest and nobody has claimed the store since. It marks the directory `root-writer`, and the next start
   opens a timeline from there. Point the other replicas at the new writer.

The commit path has no new lock: safety comes from the check of `P` in the job that writes the
marker. If the chosen replica cannot start, the same command promotes the old directory. That is
allowed only while no promoted directory has started as a writer: two would delete each other's
bytes. The owner object enforces it.

A writer refuses the handover once a client has opened a collaboration session, because edits that
a room has accepted are stored only by the last step of a drain. The operator restarts it first. To
lift this, a pause has to end the sessions and store their edits, in `crdt.rs`.

Tests: a snapshot, a handover, an overwrite and a sweep on the new writer, then a restore of the old
snapshot, with and without encryption; `promote` with a missing, added or damaged list and at
another position; two replicas with one behind, at the time limit and with the second setting; a
commit during the wait; a crash at each step; a history that continues after two handovers and still
equals a writer that never moved; and three real servers with a client that writes until refused.

### 6.10 The owner object

Built with task 11. It covers the case of §5.3 where two writers run over one blob store.

- **Claim.** Each start of a shipping writer creates `<prefix>/writer/owner/<number>`, one above the
  highest number there, before it writes to the store or deletes from it. The body has a random id.
  The highest claim owns the store. The start then removes lower ones.
- **Why numbered objects and not one that is replaced.** A create needs one condition that every
  backend has, `file:` too. A conditional replace is not needed here.
- **Look.** A writer lists the claims before a batch of deletions, at most once a second, and
  every few seconds besides. When it sees a higher one, its index refuses every later operation,
  the server drains and the process fails.
- **Which one goes on.** The newer. The older one may be a process that no one can reach any more.
  But a supervisor starts the older one again, and it would then be the newer. So a data directory
  remembers its last claim, written before the create. If somebody else has claimed the store
  since, the start is refused, and an operator has to remove that memory to go on.
- **Handover.** The token has the number of the old writer's claim. `promote` refuses once there is
  a higher one, and stores that claim in the promoted directory. So of two directories promoted
  with one token, the first to start goes on.

**What it does not do.** A look and the deletion after it are two requests, and both writers accept
changes until the older one looks. So it limits the damage of two writers. Only stage 2 excludes it,
because there every commit is a conditional create. A store that does not answer changes nothing for a
running writer: its deletions fail anyway, and the claim is no lease. Builds without the check
claim nothing.

Tests: two writers in one process and as two real programs; a directory and its copy; a claim that
was cut off between the file and the object; one that arrives late; a damaged one; and a used token.

## 7. Stage 2, automatic failover

**The shared log is the commit point.** For each group, the writer creates one object with
create-only semantics. Its content is a segment of §6.3 with the lease epoch in its header. The
writer publishes the position and releases replies only after the create succeeds. It has **at
most one create outstanding**. **The object comes first and the local journal second.** So an index
never has an entry that the log lacks, whenever its process stops, and it can always go on from its
own position. The directory of such a writer keeps the marker `root-replica`, because only the log
says who may write: after a crash it opens as a replica at once. A write to both at once would save a local sync per group, which is small beside a
request to an object store, and would make every index that stopped in between useless.

**The lease only decides who tries.** One object holds an epoch, an owner and a renewal
counter, and is changed only by ETag compare and swap. A candidate takes over after it has seen
the object unchanged for the lease time on its own monotonic clock. A wrong clock makes that
too early or too late, never unsafe. Release is a conditional put, not a delete, because some
compatible stores ignore conditions on delete. Every start of a writer raises the epoch, a
restart included. Turning stage 2 on claims the lease, stores a first snapshot and creates the
snapshot pointer of §7.2.

### 7.1 Epoch streams and seals

Create-only refuses a stale writer only **while the object exists**, and retention deletes
objects. With one sequence of slots, a writer paused before its create could wake up after its
slot was fenced, covered by a snapshot and deleted. Its create would succeed, and it would
acknowledge a write that is in no history. So each epoch has its own stream, and the object
that ends a stream is never deleted:

```text
lease                                       epoch, renewals, holder, address
image                                       the snapshot pointer: epoch, slot, name of the image
log/<epoch, 20 digits>/<slot, 20 digits>    one group of entries (§6.3), or one seal
seal: magic "SPQSEAL1", this epoch, this slot, next epoch
```

**The slot is the sequence number of the first entry in it** (§6.1), and the timeline of a writer has
its epoch in the upper half. So the position of an index says where the log goes on after it, and
nothing else has to be stored with an index. A seal uses up no number: the next stream begins in the
slot where the last one ended.

**An index can end inside a group.** A crash can leave the first commits of a group in the local
journal without the rest. Then no object begins where the index goes on, and that slot looks like the
end of the log, although the object before it has more. Whoever goes on from an index therefore
finds the object with its last entry before it takes an empty slot for the end (§7.2, step 2).

A writer creates only in its own epoch's stream, at the slot after its last one. A seal has no
position and no entry; it says which epoch continues the log. The chain of streams joined by
seals **is** the history. A paused writer finds either its own entry or the seal in its slot,
for ever. The cost is one small permanent object per writer start, restarts included, and now
and then a useless one (§7.2, step 4).

Alternatives rejected: read the lease again after every create (safe, but one more round trip
per group); a permanent tombstone per slot (one object per group for ever); a waiting time
before deletion (safety would rest on clocks).

### 7.2 Taking over

1. Raise the epoch by compare and swap. Call it `e`. Then read the retained snapshots' key lists
   (§6.9), and stop if one cannot be read.
2. Go on from the own index. Without one, read the snapshot pointer: the image, and the epoch
   and slot from which the log continues. If its epoch is above `e`, stop. Load the image.
   If no object begins where the own index ends, read the pointer too. If it is past that place, load
   the image. If it is at that place, the index ends with a whole group. Otherwise look for the
   object that has the last entry of the index: at the number of that entry, then at the
   numbers below. Apply what the index lacks of it. If it is gone, begin this step again.
3. Read the log from there, applying entries. At an empty slot, create a seal that names `e`,
   and read the slot again.
4. At a seal that names a higher epoch than `e`, **stop**: another candidate has the lease. At
   any other seal, read the snapshot pointer, **before following it**. If it has moved past the
   seal, retention may have emptied that slot before the seal came: load the image, as in step 2,
   and go on with step 3. The useless seal harms nobody, because the pointer is already past it.
   Otherwise, if the seal names a lower epoch, continue in that stream with step 3. If it
   names `e`, the end is sealed. Go to step 5.
5. Start a timeline as the first object of the stream for `e`, begin a lifecycle epoch, and retire
   the encryption write keys. Create that object like any other; if the slot is taken, stop.
6. Only now accept writes, answer head calls and start the reconciler.

An earlier form of this record read the pointer again only at the seal that names `e`. A candidate
could then follow a useless seal of somebody else, past entries that it never read. It noticed that at
the end and started again, but its own index was wrong by then. The model of §7.5 found that a
confirmed write was lost this way. With the pointer read at every seal, an index is right after
every entry, so a process that stops in the middle can use its index later. Another form had no look
back in step 2. A crash test of the engine found that such a candidate sealed the log inside a
confirmed group, and lost the rest of it.

A candidate that stalls after step 1 can do nothing later: either its seal comes first and the
next candidate reads its entries, or it finds a seal with a higher epoch.

An operator's snapshot is acknowledged only after its list is stored **and** a lease check (§7.3)
that starts after that. A writer that takes over later therefore reads the list in step 1.

**Retention.** Snapshots go to the object store. The writer then moves the snapshot pointer by
compare and swap, only forward, and only then may anyone delete entries before the pointer.
Seals stay. A garbage entry from a late duplicate create is before the pointer too, so the next
pass removes it.

**A follower** that finds an empty slot below the pointer has fallen behind retention, as with
`410`. It must read the pointer before it treats an empty slot as the end, and before it follows
a seal, as a candidate does. When it starts again from its own index, it looks back as in step 2.

### 7.3 Reads

A head answer is current if no other writer can have committed before the call arrived. The
writer reads the lease object **after** the arrival, once per batch of calls, and answers only
if the epoch is its own. No clock is involved. The writer's own answers to clients need the
same check. A higher epoch means stop.

An operator may opt out and answer from memory while the lease is valid on the local clock,
with a margin. That is unsafe when the machine is suspended or the virtual machine is paused,
since the clock may stop with it, and it needs clocks that run at similar rates. The setting
must say so.

### 7.4 How each failure ends

| Failure | Result |
|---|---|
| Paused former writer resumes in a commit | Its slot holds the seal. The create fails, it answers no one and stops. Its own journal never had the entry |
| Create times out | Read the slot. Own entry: committed. Seal: stop. Empty: send the same create again. If the entry had been stored and then deleted by retention, it was committed, and the copy is garbage before the pointer |
| Two candidates | One wins each seal. The one with the lower epoch stops, or its entries are read by the other |
| Paused former writer answers a read or a head call | The lease check of §7.3 fails |
| Paused former writer deletes bytes | Every delete follows a marker commit in its own stream (§6.6). If that commit succeeded, it is in the history, and no record names the key again. This is also why no conditional delete is needed (#6330) |
| Paused former writer publishes a snapshot | The pointer's compare and swap fails, or the image covers only entries on the chain |
| Upload for a new blob, then crash | An unreferenced blob, collected later as today |
| Log store unreachable | Writes and strict reads stop |
| Loss of the writer's disk | Bootstrap from the snapshot pointer and the chain |

**Requirement on the store:** create-only put, compare and swap on put, and strong reads after
writes. Startup runs a probe that races two creates and one stale swap, and refuses a store
that accepts the loser. The bucket must have no lifecycle rule that expires log objects.

**The log and the images hold the index in plain form.** Without stage 2 the object store holds only
bodies, and with encryption only ciphertext. So the bucket needs the protection that the index
volume has, such as encryption with a key of the customer. A server with encryption of bodies refuses
this mode, because its operator expects that the object store never sees plain data. Encrypted
segments (§10) would lift that.

**Cost.** Every group waits for a remote write, so latency rises, larger groups form, and
requests grow with groups. This is why stage 2 is a separate mode. A quorum of log receivers
(option H, or Neon's form) would replace the object store behind the same interface.

### 7.5 Checking the protocol

`crates/sparq-lws-blob-object/tests/failover_model/` is the protocol of §7.1 to §7.3 as a small
program. It goes through **every** order of events for small cases: a writer and one or two
candidates that may stop for ever or go on much later, creates that arrive late, twice or never,
groups of commits and a crash inside one, images, pointer moves, deletion at any allowed moment, head calls, a follower, processes that start
again with their own index, and the key lists of operator snapshots with the deletion of bodies.

In each state it checks that every confirmed write is in the history and in the index of the current
writer, that no writer, image or follower has another history, that no answered position lacks a
write confirmed before the call, and that no body is deleted that the current index or a confirmed
snapshot names. It also checks that a process which nobody disturbs can always take over, and that a
follower can always read the whole log.

Each rule can be switched off, and a test shows that something breaks without it: seals that are
never deleted, the pointer read at a seal, the stop at a higher epoch, the pointer replaced by
version, deletion only behind a moved pointer, no answer before the entry is stored, the object before
the local journal, the lease check and its start after the call, and the order of lease, key lists and
answer for a snapshot.

**Not in the model:** clocks, because no rule depends on one, a store that breaks its contract, and
turning stage 2 on. A change of the protocol starts in the model. Run its larger cases too, with
`--release -- --ignored`.

`tests/shared_log.rs` runs the real code for the same steps, with several processes at once over a
store that loses answers and delivers writes late or twice. Each process stops at a random request
and starts again with the index that it has. In the end, a last writer has every confirmed write
once, and no index and no image has anything else. The same runs against a real S3-compatible server.

Still to come with the server: a writer paused at every step of commit, head call, snapshot and
reclaim, and a history checker for C1 to C5 while writers are killed.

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
| Notification fan-out | Stage 1, task 10 of §12 | Each instance derives events from the frames that it applies and sends them after apply, so C6 holds locally. Webhooks stay with the writer |
| Reconciler leader lease | Stage 2 | It is the writer lease, not a second one |
| Automatic failover, rolling upgrade without a drain | Stage 2 | §7 |
| Routing for several writers | Stage 3 | §8 |

So `sparq-lws-coord` does not need to be a general Redis coordination layer: stage 1 uses the
replay store that exists, and stage 2 needs a lease and log over an object store. For the LWS
server this replaces two points of the older ADR: replicas come before pod sharding, and the
journal is shipped instead of a separate change format.

## 10. Out of scope

- Writes accepted by more than one instance for the same storage.
- Automatic or forced promotion in stage 1. After an unplanned loss, the operator restores a
  snapshot that was copied off the host, as today. Until task 7, copy **every** retained snapshot
  to the new data directory: a writer deletes bytes that only a missing one names.
- LWS mode on replicas in the first slice. Some LWS operations are several commits under a
  lock in the process. A replica could show a state between them, so they must be listed first.
- The filesystem blob backend, on a shared volume or not, and replication of blob bytes.
- Point-in-time recovery (#918). The ship log and snapshots are the parts it needs, but its
  retention rules are different.
- Regions, encrypted segments and `sparq-server`.

## 11. Open questions

1. What does the position cost? Each commit adds two records to its frame and to the small
   graph's `wal.log`, and interns one new literal. A dictionary and a WAL only shrink at a
   compaction, and replay at open reads what has gathered. Measure commit cost and growth in
   task 1, before the format is fixed. If growth matters, rewrite that one small graph at a
   checkpoint. The fallback for commit cost is a new frame version.
2. Does `redo_txn_op` run inside a group for `Create` and `Drop` without further change? It was
   read, not tried. The group code buffers WAL bytes and the redo code goes through the same
   helpers, so it should.
3. What reclaim delay and query deadline suit real storages? Dropped bytes stay for the delay,
   and a query over a large storage needs time.
4. Which object stores pass the startup probe of §7? MinIO does, in the release that
   `lws-conformance.yml` pins. No other store has been tried.

## 12. Follow-up tasks

Each is one pull request and can be reviewed alone. File them as issues when this record is
accepted. **Tasks 1 to 6 are the first useful slice, in this order.** Task 4 needs none of the
others and may start at any time, but must be merged before task 5.

| # | Crate | Task | Needs |
|---|---|---|---|
| 1 | `sparq-core` | Directory roles and position: the markers of §6.2, position and history in every frame, turning on and off, refusal of writes at the entry points of §6.3 that bypass the journal, marking a copy as an image. Answers open question 1. Behind a feature, off by default; every build knows the markers. Tests 1 to 5, with the history function in place of the feed | – |
| 2 | `sparq-core` | Ship log: segments, append, publication, repair at open, size cap, and a reader that stops at the published position. Tests 6 to 9 | 1 |
| 3 | `sparq-core` | `apply_shipped`, and a replica directory made from an image. Tests 10 to 14 | 2 |
| 4 | `sparq-lws-core` | One reclaim queue with a delay for **every** byte deletion, the reconciler's included, and a start-up pass in Solid mode. Default zero. Test 15 | – |
| 5 | `sparq-lws-core` | Writer side: the setting, the two routes with their own token, the fingerprint, snapshots marked as images, restore, metrics. Tests 2 and 8 again, over HTTP | 2, 4 |
| 6 | `sparq-lws-core` | Replica mode on the object backend: bootstrap command, pull loop, strict reads, refusal of writes, fingerprint check, `e1-` refusal, query deadline, `503` for missing bytes and failed reads, start-up checks, deployment guide and `SKILL.md`. Tests 16 to 25 | 3, 4, 5 |
| 7 | `sparq-core`, `sparq-lws-core`, `sparq-lws-blob-object` | Planned handover (built): snapshot lists in the blob store first, then the route and commands of §6.9 with the tests there | 6 |
| 8 | `sparq-core`, `sparq-lws-core` | Snapshot download route, a first start from it, and a newer image in place of the index while the process runs (built, §6.5). Tests: a download cut at every byte, changed bytes and names, a snapshot removed in the middle, revoked access, encryption | 6 |
| 9 | `sparq-lws-core` | Bounded mode and position tokens. Tests: refusal at the limit, a suspended clock, a wall clock that jumps, and a token from before a writer restart, a restore and a bootstrap | 6 |
| 10 | `sparq-lws-core` | Notifications from applied frames; list the multi-commit LWS operations, then replicas in LWS mode | 6 |
| 11 | `sparq-lws-blob-object`, `sparq-lws-core` | Conditional put, conditional update and the startup probe, tested against a scripted store and one real compatible server **first** (built: `Records` in `sparq-lws-blob-object`). Then the first use: an owner object that a writer claims at open and reads before each batch of deletes (built, §6.10) | 4 |
| 12 | `sparq-bench` | Commit cost with shipping on, replica apply rate, strict read cost. Results go to the benchmark store, not to markdown | 6 |
| 13 | `sparq-lws-blob-object`, `sparq-core`, `sparq-lws-core` | Stage 2: committed model first (built, §7.5). Then lease, epoch streams, snapshot pointer and takeover over the object store (built: `SharedLog` in `sparq-lws-blob-object`). Then the commit point in the engine (built: `Graph::open_shared_writer`), the images, and takeover and promotion in the server | 7, 11 |

## 13. Sources

All accessed 2026-12-24, except RFC 9449 on 2026-12-28. Sources marked † were seen only as search excerpts.

- [s3][s3]: Amazon S3 API model, `PutObject` and `DeleteObject`
- [os][os]: `object_store` crate, conditional put
- [slate][slate]: SlateDB RFC 1, manifest and fencing
- [delta][delta]: Delta transaction log protocol
- [lites][lites]: Litestream S3 leaser
- [litefs][litefs]: LiteFS architecture
- [pgha][pgha]: PostgreSQL, high availability (documentation source)
- [pgtl][pgtl]: PostgreSQL, timelines (documentation source)
- [neon][neon]: Neon safekeeper protocol
- [raft][raft]: Ongaro and Ousterhout, "In Search of an Understandable Consensus Algorithm
  (Extended Version)", §8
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
- [rfc9449][rfc9449]: DPoP, proof replay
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
