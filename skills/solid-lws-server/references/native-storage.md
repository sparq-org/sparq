# Native data-directory boot

`SOLID_SERVER_DATA_DIR` (unset by default) selects a data root with the RDF index
at `<data>/index` and resource bytes at `<data>/blobs`. It implies
`PSS_SPARQ_BACKEND=embedded`; explicitly selecting any other backend refuses boot.
Setting it together with a non-empty `SOLID_SERVER_SPARQ_DIR` also refuses boot.
The legacy `SOLID_SERVER_SPARQ_DIR` setting still opens an existing snapshot and
retains the durable-index/in-memory-blob refusal. A directory-backed index opened
through this legacy path also compacts on graceful shutdown.

The default native build opens `FsBlobStore` at `<data>/blobs`. `embedded-sparq` is required; `blob-fs` is required when no object URL is set.
A missing feature refuses boot with a message naming it.
The default-off `blob-object` feature lets `SOLID_SERVER_BLOB_URL` replace only
the byte plane; its URL and provider options are described in
[object storage](blob-object.md). The offline directory-copy backup and restore
procedure covers only the filesystem blob backend. Without a data
directory, the native binary uses in-memory blobs.

The default provider `none` checks `<data>/format.json` before opening either plane:

```json
{"schema":1,"index":{"major":1},"blobs":{"major":1}}
```

An absent marker is published atomically (temporary file, file sync, hard link,
data-directory sync) only if both plane directories are absent or empty. Publication
never replaces a concurrently created marker; that marker is validated instead. Existing
plane content without the marker is refused as a foreign directory. An unknown
schema, incompatible index/blob major, or malformed marker refuses boot. A marker
without an index resumes first boot. An absent `blobs.backend` denotes
`"filesystem"` for compatibility. Object boot writes
`"blobs":{"major":1,"backend":"object","url":"s3://bucket/prefix"}`.
The backend and exact URL must match on every reopen, including a marker-only
first boot. Backend/location changes require migration; credentials and provider
options are not recorded and may rotate without changing the namespace. Do not remove the marker from an existing store.

With `SOLID_SERVER_CRYPT_PROVIDER=local`, a build with `crypt` upgrades blobs to
`{"major":2,"encryption":"envelope-v1"}` under the index lock after validating
existing keys. This is one-way; `none` and older binaries refuse the upgraded
directory, and [online snapshots](#online-snapshots) taken before it cannot be restored. See [blob encryption](blob-encryption.md) for KEK backup and format details.

`EmbeddedSparqClient::open_or_create(dir)` delegates empty-store creation,
interrupted-swap recovery and exclusive locking to the core. Its I/O result preserves
`WouldBlock` when another holder owns the directory. The index's `<data>/index.lock`
and `<data>/index/sparq.lock` guard the data root; there is no separate `LOCK` file.
The index lock is held before the blob constructor opens the store and sweeps
abandoned writes from `blobs/tmp/`. A second boot that cannot acquire the index
lock never opens or sweeps blobs. `SOLID_SERVER_WAIT_FOR_LOCK_SECS`
(default `0`) is a non-negative integer: data-directory boot retries only
`WouldBlock` with bounded backoff until that duration, then reports the lock path.
Other errors fail immediately.

## Owner-only storage directories

On Unix, every storage directory the server creates has mode `0700`: a missing
`SOLID_SERVER_DATA_DIR` (and missing parents), `index/`, `blobs/` and its fan-out,
`snapshots/` and the unfinished snapshots in it. Compaction and
`restore-snapshot` give the replacement index directory the group and mode of the
one they replace. If the server may not give it that group, the group it has instead
gets the access all other users have. The lock files beside the index are created `0600`. On other platforms
the platform's default permissions apply.
`store::embedded::owner_only_dirs()` returns the `DirBuilder` used here.

Directories that already exist keep the mode the operator set. When an existing
data directory is accessible by users other than its owner and group, boot logs
one warning naming the directory and its mode, and continues. Remove that access
with `chmod o-rwx <data>`. Group access is not reported, because Kubernetes grants
it through `fsGroup`, which the Helm chart sets. By default Kubernetes adds that access to
everything in the volume at every mount, so `index/`, `blobs/` and `snapshots/` do not
stay `0700`. With the chart's `fsGroupChangePolicy: OnRootMismatch` they do, unless a
volume that already holds data is mounted with a root that lacks the expected group or
access, such as a restored copy.

`index/` is made owner-only just after it is first created. If the server stops between
those two steps, `index/` keeps the default mode, and later boots treat that as the
operator's choice. After an interrupted first boot, stop the server and run
`chmod 700 <data>/index`.

A directory from an earlier release keeps its previous mode. To narrow one, stop the
server and run `chmod 700 <data>/index <data>/blobs <data>/snapshots` for those that
exist.

A `file://` object location is not covered, nor is a directory you create for a
restored archive. `tar -p` gives that directory the mode of the archived one, so the
restore steps below make it owner-only after extraction.

## Embedded snapshot reopen and lock handles

With `embedded-sparq`, `EmbeddedSparqClient::open(dir)` opens a saved graph and
keeps its directory locks on the graph's actor thread. Dropping the last client
drains queued jobs and joins that thread before returning. A save into the open
directory compacts it; a save elsewhere writes an independent snapshot.

The graph holds `<dir>.lock` beside its directory when available, and `sparq.lock`
inside it. An inside-only holder can serve a store whose parent is not writable,
but cannot compact by renaming the root directory. Never remove these lock files
while the directory may be in use.

On Unix, forked or duplicated descriptors share one open file description and its
advisory lock. Closing the parent's descriptor alone can leave that lock held by a
child between fork and exec. The owning process now explicitly unlocks both files
before closing them, releasing the shared lock even while inherited descriptors
remain open. A guard records its owning process and skips explicit unlock if it is
dropped in a forked child, preserving the parent's live lock. Staging locks and
inside locks moved during a swap use the same release rule. Independent shared
readers and mapped views retain their locks until their final owners drop.

The embedded snapshot opener attempts the graph open once and immediately refuses
contention from a live holder. It needs no retry for a just-dropped graph's inherited
handles. Data-directory boot keeps its separate configured wait, including the default
zero wait, and exponential backoff starting at 10 ms and capped at 250 ms.
`EmbeddedSparqClient::open_or_create`, `Graph::open`, and `DirLock` also keep immediate
refusal on contention. No directory-lock protocol or stored-file format changes.

The descriptor lifetime follows the documented
[Linux `flock` semantics](https://man7.org/linux/man-pages/man2/flock.2.html) and
[macOS `flock` semantics](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/flock.2.html).

## Durability and shutdown

Durability is checked in both directions. A durable/shared index with in-memory
blobs refuses boot. Durable blobs with an ephemeral index also refuse unless
`SOLID_SERVER_ALLOW_INCONSISTENT_DURABILITY=1` (default unset) explicitly allows
that inconsistent combination; this override never permits a durable index with
ephemeral bytes.

A write goes to the log (`wal.log`) of the graph it changes, and each resource has a
graph of its own. Compaction folds the logs into the index and empties them. The native
server compacts a directory-backed embedded index in two ways:

- While it runs, it folds single graphs when the logs together reach a size.
- At shutdown and for each [online snapshot](#online-snapshots) it rewrites the whole index.

### While the server runs

`SOLID_SERVER_SPARQ_WAL_COMPACT_BYTES` is the size of all logs together that starts a
round. The default is 256 MiB (`268435456`), and `0` turns the rounds off. The server adds
up the logs once per minute. Logs under 4 KiB are not counted and not folded. The value is
a trigger: writes go on during a round, and the logs can pass it between two checks.

A round folds one graph at a time and starts with the largest log. Requests to the index
wait only while one graph is folded, for a time that depends on that graph and not on the
number of resources. After each fold the server pauses for four times as long as the fold
took, so that waiting requests go first. The round ends when the logs left are under half
of the value.

The log of the default graph can only be folded with the whole index, so it stays until
the next shutdown. The server keeps its own records in named graphs, so this log grows only
when something else writes to the default graph. The server warns when this log alone
reaches the value.

Each fold writes a second copy of that one graph beside it. The server folds a graph only
when the volume has room for this copy, plus a quarter of its size and 64 MiB. Otherwise
that graph keeps its log and the round goes on with the next one. The same happens when a
fold fails: the graph stays in use with its log. A platform that cannot report free space
skips this check.

The server writes these lines to standard error:

- `WAL compaction started: ... graph(s), ... bytes of logs`
- `WAL compaction complete: folded ... graph(s) in ... seconds`
- `WARNING: WAL compaction incomplete: ...`, with the first graphs that kept their logs as
  `named/<slot>` and the reason

After each round in a row that ends with a warning the server waits twice as long before
the next check, up to one hour. A shutdown ends a round after the current fold, without a
`complete` line.

### Whole compactions

A shutdown and an online snapshot rewrite every graph, so their time grows with the number
of resources. Every request that reads or writes the index waits meanwhile. With many
resources an online snapshot can take longer than the request timeout, and those requests
then fail. A write that timed out can still commit afterwards. `/livez` and `/readyz` do
not use the index and stay green.

A whole compaction writes a complete second copy of the index beside the live one, then
renames it into place. Mount the data volume above the index directory: a directory that is
itself a mount point cannot be replaced, so a whole compaction fails there. Folding single
graphs works there. Keep more free space on the index volume than the index takes, plus a
quarter of its size and 64 MiB. Retained snapshots hold full index copies on the same volume
and count against that space. A copy that fails part-way is removed at once, and the live
index and its journals stay in use. The replaced copy is removed in the background and can
still use its space for a while.

### Shutdown

By default SIGTERM or Ctrl-C stops accepting and gives open TCP requests ten seconds to finish.
HTTP/3 connections close at once. A TCP connection still busy then, such as a client that has
stopped reading its response, is abandoned so that it cannot hold up the steps below. The
[time limits](#time-limits) also bound writes in progress. Allow for them, plus time for
compaction, in an orchestrator's stop timeout. The server stops WAL monitoring and the periodic
reconciler at once and ends re-encryption before its next body or blob cleanup and a key rewrap
before its next key. It waits for them before `EmbeddedSparqClient::compact()` runs on the
embedded actor for a directory-backed index. Successful compaction empties its journals;
a failure is logged and returns a non-zero exit while retaining recovery data.
Dropping the final client joins its actor and explicitly releases its index locks.

## Drain and handover

The native binary reserves `POST /admin/drain` at the listener root in both
protocol modes, including with a mounted LWS base. With no
`SOLID_SERVER_DRAIN_TOKEN` (default), the POST returns 404. If configured,
use a random token of at least 32 printable ASCII characters without spaces
(shorter tokens fail startup) and send a single `Authorization: Bearer <token>`
header over TLS or loopback only. Missing, duplicate or wrong
credentials return 401. An authorized POST returns 202, including repeated
requests during drain. Keep this operation private and separate from ordinary
resource write permissions. Alternatively set `SOLID_SERVER_DRAIN_ON_SIGTERM`
to `1` or `true` (also `TRUE` or `True`; surrounding whitespace is ignored;
default off) for the same transition on Unix SIGTERM. Startup logs when it is
on. Other values and Ctrl-C retain ordinary graceful shutdown.

The first trigger wins. At drain start the server cancels the periodic blob reconciler
and WAL monitoring, ends re-encryption before its next body or blob cleanup and a key
rewrap before its next key, changes `/readyz` to 503 and keeps `/livez` up. It rejects
new mutations before dispatch with `503`, `Content-Type: application/problem+json`,
`Cache-Control: no-store` and `Retry-After: 2`. GET, HEAD, OPTIONS, QUERY and the
enabled query-only SPARQL POST continue through normal authorization. New WebSocket
upgrades get the same 503 as writes. Active collaboration sockets finish the current
frame and disconnect. Edits the relay accepted are stored before the checkpoint, within
the limits below. Keep unacknowledged edits locally for
[resynchronization](collaboration.md) after reconnecting. History sweeps and LWS
subscription expiry stop at drain start; a notification stream that ends during the
drain keeps its stored subscription until it expires, and a webhook that fails then
keeps its own. A snapshot in progress completes before the checkpoint, and
`POST /admin/snapshot` and the `/admin/crypt/` routes get the same 503 as other mutations.
Repeat an interrupted [rewrap or
re-encryption](blob-encryption.md#rotation-and-recovery) on the replacement. Once
admitted requests and their held work finish, collaboration rooms have stored their
accepted edits and GC has joined, the actor compacts and syncs the durable index.
Ordinary graceful shutdown waits for the same work after the listeners stop. The
listeners then shut down gracefully. Event streams end so clients can reconnect. The
graph keeps its locks until the last handle drops. Compaction errors propagate to
process exit.

### Time limits

No client can hold the index lock indefinitely. In a drain and in an ordinary
shutdown, these limits apply in order:

1. Admitted requests get ten seconds. A request whose body is still arriving
   then is refused with the drain's 503 and writes nothing.
2. Work that no longer needs a client, such as a write waiting for the blob
   store, gets ten more seconds. Then the checkpoint goes ahead of it.
3. Collaboration rooms get 30 seconds to store accepted edits, which matters only
   when the store keeps failing. A room whose log has no space for its edits
   does not wait. The server logs each room that still had unstored edits.
4. Listeners get ten seconds to close their connections: after the checkpoint
   in a drain, and from the start in an ordinary shutdown.

With encryption, the checkpoint also waits for the key or body that key maintenance is
working on. That can take a minute or more when the key service is slow.

If admitted work is still running at the end, the process exits at once and logs
it. It keeps the index locked until it is gone, so that work cannot write after a
replacement takes over. An index update that reached the journal is recovered by
the next start. One that did not is lost, as in a crash, and was not acknowledged.

A replacement validates the marker before it waits and again after it acquires
the lock. It starts the optional reconciler at listener readiness after opening
both planes. Only one instance serves the data directory at a time. Allow for
read retries across the listener gap. See the [deployment and rollback recipes](../../../deploy/lws-handover.md).

For Rust hosts, create one `sparq_lws_core::drain::Drain::new(token)` per process and
call `wrap(router, cors, query_path)` on the assembled router. Pass the exact read-only
SPARQL POST path, including any mount prefix, or `None` when absent. Also set
`LwsConfig::drain` (LWS) or `LdpState::drain` (Solid) to the same `Drain` so background
maintenance stops at drain start. After binding call `ready(|| None)` or return the
periodic task handle from that closure. Use `drain.clone().stopped()` for each graceful
listener stop and await `drain.run(serving, signal, compact)`. `run` does not know about
other background work: stop it when `drain.draining()` resolves and wait for its end at
the start of the `compact` future. The signal future yields `true` for handover and
`false` for ordinary shutdown. The serving and checkpoint futures return the same result
type. A host may also call `begin(true)` directly. If `unfinished()` is true after `run`
returns, end the process while still holding a client clone. Otherwise drop all router
and client clones at shutdown so the next owner can take the lock.

## Online snapshots

Use this procedure to roll back a native `SOLID_SERVER_DATA_DIR` on its existing
volume and blob backend. It works in Solid and LWS mode. A snapshot shares
immutable bytes with the live store, so keep an independent backup for loss
of the volume, bucket or external key material. Restore is a rollback for a
healthy index: it opens the live index first, to take its lock, and does not repair
a missing or damaged one. Use a backup for that.

A snapshot taken before encryption is first enabled cannot be restored afterwards.
The first encrypted start changes `format.json`, which must match exactly. Make an
[offline backup](#make-an-offline-backup) as the rollback point for that upgrade.

1. Configure a dedicated random `SOLID_SERVER_SNAPSHOT_TOKEN` through your secret
   manager at startup. The default is unset, which leaves the route unregistered.
   A configured token must be nonempty visible ASCII without spaces and requires
   a data directory. Restrict the route to operators and use HTTPS.
2. At the native origin, send an empty POST with one bearer credential. This
   route is outside the storage mount. Only POST to that exact path is
   intercepted. Other methods still reach the storage router unchanged, so a
   resource allocated there stays readable and writable. Save the returned decimal timestamp
   string exactly, without converting it to a floating point number.

   ```sh
   curl --fail --request POST \
     --header "Authorization: Bearer $SOLID_SERVER_SNAPSHOT_TOKEN" \
     https://solid.example/admin/snapshot
   ```

   A successful request returns `201 Created` and `{"timestamp":"<timestamp>"}`.
   A missing or incorrect credential returns `401`, and a failed snapshot
   returns `500`. Wait for completion. The actor finishes earlier writes, compacts,
   copies the index and publishes the manifest before processing later index
   jobs. Requests can queue during this work. Reserve space for compaction and
   an independent index copy, which stays until the snapshot is expired. A disconnected request may still complete.
3. The server publishes `snapshots/<timestamp>/` by rename after syncing the
   copied `index/`, `format.json`, sorted `blob-keys.txt` and its
   `blob-keys.sha256` checksum. Each line is one logical key, including any
   pool prefix. Leave all four together. The checksum detects a truncated
   manifest at boot. Directories named `.pending-*` are unpublished.
   The next start removes one left by a stop during the copy. On an object
   backend the server first stores the same key list there. See
   [snapshots on an object backend](#snapshots-on-an-object-backend).
4. To roll back, stop the server. Retain the same base URL, protocol, blob
   configuration and any encryption keys. With the original storage settings
   in the environment and `timestamp` set to the saved string, run

   ```sh
   sparq-lws-core restore-snapshot "$timestamp"
   ```

   The command exits without serving. It immediately refuses a busy writer
   lock. It checks the data format, exact marker match, manifest checksum,
   agreement with the snapshot index and existence of each key before using
   the core's recoverable index swap. Each filesystem key must open as a
   readable regular file. Restart after success. Later resources
   disappear from the live index. A reconciler pass after the usual grace
   period removes later blobs unless another retained snapshot needs them.
   Set `SOLID_SERVER_RECONCILE_INTERVAL_SECS` to a positive integer to enable
   periodic sweeps.

Every retained manifest contributes pins on startup, even with the route
disabled. Inline reclaims, interrupted cleanup and orphan sweeps respect the
pins. The composite store reserves each new key on the shared index lifecycle
before publishing its bytes. A sweep skips reserved keys and holds its own
reservations through the final check of live references and pins and the
delete. These reservations apply within the single writer process.
Retaining a base does not retain later inserts outside the saved manifest.
To expire a snapshot, stop the server, move its complete timestamp
directory out of `snapshots/` and restart. Keys still used by the live index
or another snapshot stay pinned. A moved snapshot loses retention protection,
on an object backend only after `forget-snapshot`.
Only the periodic orphan sweep frees the bytes that it alone kept, and the sweep is
off by default. Set `SOLID_SERVER_RECONCILE_INTERVAL_SECS` to a positive integer, or
those bytes stay on the backend.
Use a snapshot-aware binary while retaining snapshots.

### Snapshots on an object backend

With `SOLID_SERVER_BLOB_URL`, a writer keeps the key list of every snapshot in the
blob store too, as `<prefix>/pins/<timestamp>`. So a writer that starts with another
data directory over the same blobs, such as one restored from a backup, still keeps
the bytes of older snapshots. No setting is needed.

- `POST /admin/snapshot` stores the list before it publishes the snapshot. If the list
  cannot be stored, it returns `500` and publishes nothing.
- Each start stores the lists that the snapshots in `snapshots/` still lack, then pins
  the keys of every list in the blob store. If it cannot read one of them, or if one
  differs from the snapshot in `snapshots/`, the server does not start. Without the whole
  set it could delete bytes that a snapshot needs. The credentials must allow listing,
  reading, creating and deleting under `pins/`.
- The start log names the snapshots that are not in this data directory. To restore
  one, copy its timestamp directory into `snapshots/` first.

Moving a snapshot's directory away does not expire it here. Stop the server, move the
directory out of `snapshots/`, then remove the list:

```sh
sparq-lws-core forget-snapshot "$timestamp"
```

The next start no longer keeps bytes for that snapshot. The command refuses while the
server runs, while the directory is still in `snapshots/`, and on a replica. Use it as well
for a snapshot that failed or was interrupted after its list was stored: the start log
names it. To replace a damaged list of a snapshot that you still have, move its directory
away, run the command, move the directory back and start the server.

An earlier build reads only its own `snapshots/`. Before you return to one, copy the
directories of all snapshots that you want to keep into it.

For object storage, enable bucket versioning and configure lifecycle rules to
retain the required versions through the recovery period. Keep current objects
in the dedicated prefix available for the lifetime of their references.
Restore externally removed objects to their original keys before running the
command. The server uses the current objects and never selects older versions.
For encrypted storage, retain the matching KEK separately along with the
protocol and pod scope. A snapshot taken before a rewrap needs the previous KEK. Restore applies the startup key checks to wrapped
key records in the snapshot index before replacing the live index.

Rust integrations validate the marker and open the data root with
`EmbeddedSparqClient::open_data_dir(data)` to load pins under lock. With the
`blob-object` feature and an object backend, then call
`client.share_snapshot_pins(object_blob_store).await?` before anything can delete a
blob. It stores and pins the key lists and returns the timestamps of the snapshots that are
not in `data`. Use
`client.snapshot().await?` to create a snapshot. `EmbeddedSparqClient::open_snapshot(data, id)`
returns a writable fork of the saved graph and its checked key set for offline use
under the live index lock. The saved files stay unchanged. The fork leaves out insert
records of documents that were being deleted as the snapshot was taken.
Use `EmbeddedSparqClient::over(image.fork())` for an isolated
actor over a further fork of that graph. For encrypted restores, validate the keys
on one such actor. Then call `into_restore_image().await?` on another, while
it has no other handle, and pass the returned graph to `live.restore_in_place`.
The saved wrapped keys remain available for reads. The next write in each pod
generates a fresh key, also after restoring the same snapshot again.
Bare `open`, `open_or_create` and `save` operate only on graph
directories and do not manage retained blob references.

## Backup and restore

Encrypted blobs protect against lost or stolen volumes and snapshots, storage
admins and cloud or backup operators with byte-plane access and no key grant.
Root on a running host can still read memory and the mmap'd index.
**The sparq index stores RDF in plaintext on disk and requires a CMK-encrypted
block volume (EBS, Azure Disk or dm-crypt).** Application-level index encryption
is research (#2567). Equal plaintext and media types can yield equal ETags across
pods. Stored inserts use opaque tags.

This procedure uses the durable `SOLID_SERVER_DATA_DIR` contract with the default
native build and filesystem blob backend described above. It applies to both Solid
and LWS protocol modes. It does not back up ephemeral in-memory storage or a
remote SPARQ service. An index-only snapshot does not include resource bytes.

When `SOLID_SERVER_BLOB_URL` selects object storage, including `file://`, the bytes
live in the separately configured object namespace. Stop the server
and coordinate the index backup with a separate backup of that entire namespace;
preserve object keys, including the pool layout. Restore both to the same stopped
state before restarting. `format.json` must still record the same backend and
exact URL, while provider options and credentials may rotate. A changed backend
or URL requires migration; editing or removing the marker does not migrate bytes.

With encryption enabled, archive the directory exactly as stored: preserve the
major-2 marker (`blobs.major=2`, `encryption=envelope-v1`), all `e1-` bodies
(including `$pool$e1-`), any legacy `b1-` bodies, and the index's wrapped-key
records. Copying ciphertext does not require decryption. Back up the local KEK
separately, retain its restricted permissions, and restore that same KEK before
starting a build with `crypt` and `SOLID_SERVER_CRYPT_PROVIDER=local`. Preserve
the protocol and configured pod scope used to wrap keys. Provider `none` refuses
the restored major-2 directory; a missing or different KEK prevents decryption.
For a backup taken during [rotation](blob-encryption.md#rotation-and-recovery),
preserve and restore both KEK files. The data-directory archive does not include
a KEK stored outside that directory.
The format upgrade preserves an object backend's recorded backend and URL.

### Make an offline backup

1. Send SIGTERM to the server and **wait for the process to exit successfully**.
   Exit status zero means requests have drained or reached their [time limits](#time-limits),
   the reconciler has stopped and shutdown compaction has completed. Sending the
   signal alone is insufficient.
   Run `wait` in the shell that owns the server process, or use the service
   manager's stop-and-wait operation and inspect the exit status.
2. With the server stopped, archive the **whole data directory**, including
   `format.json`, `index/` and `blobs/`. Include all blob subdirectories and any
   remaining journal/recovery files. The lock files are advisory and harmless to
   copy: a copied file does not carry the original process's OS lock.

For example, in the shell that launched the server in the background (and saved
its PID in `server_pid`):

```sh
set -eu
kill -TERM "$server_pid"
if ! wait "$server_pid"; then
  echo 'Server did not stop cleanly; do not treat this as a clean backup' >&2
  exit 1
fi
data_dir=/srv/solid/data
archive=/srv/backups/solid-data.tar
umask 077
tar -cpf "$archive" -C "$data_dir" .
```

Keep the archive outside the data directory, check `tar`'s exit status, and keep
the source stopped until archiving finishes. Back up deployment configuration
and external secrets separately, including any AS and notification signing-key
files configured outside the data directory. The directory archive contains
only files under that directory. Protect both the archive and the key backups
as private data.
Credentials are not stored in `format.json`.

### Restore an offline backup

1. Unpack a trusted archive into a new, **empty** directory. Do not overlay an
   existing store or unrelated files. Use a filesystem that supports the
   documented locking, hard-link and sync requirements. `mktemp -d` creates an
   empty destination:

   ```sh
   set -eu
   archive=/srv/backups/solid-data.tar
   restored_dir=$(mktemp -d /srv/solid/restored.XXXXXXXX)
   tar -xpf "$archive" -C "$restored_dir"
   chmod 700 "$restored_dir"
   ```

2. Check extraction succeeded and the root contains `format.json`, `index/`
   and `blobs/`. Restore external configuration and signing keys, use a
   compatible server build, and retain `SOLID_SERVER_BASE_URL`: stored resource
   and grant IRIs are not rewritten to a new origin. Ensure the server's OS
   user can read and write the restored directory.
   Do not combine an index from one backup with blobs from another.
3. Start with `SOLID_SERVER_DATA_DIR` pointing at that directory. For example,
   with the other settings restored in the environment:

   ```sh
   SOLID_SERVER_DATA_DIR="$restored_dir" /usr/local/bin/sparq-lws-core
   ```

Boot refuses populated `index/` or `blobs/` directories without `format.json`
as foreign data, and refuses an unsupported marker schema or index/blob major.
Do not remove or edit the marker to bypass a refusal. These are boot guards;
they cannot stop `tar` overwriting files in a non-empty destination, so always
extract into an empty directory. A copy in its own directory has independent
locks and can boot while the original runs, using a separate listener. Preserve
the public origin when checking it through that listener.

### Consistency limits and volume snapshots

Use the snapshot endpoint for an online recovery point. Copying a running
data directory directly can mix the index and bytes from different writes.
A whole-volume backup is only as consistent as the stop that preceded it. A SIGKILL, forced
container termination, failed compaction or non-zero exit is not a clean stop;
retain the original files for recovery rather than labelling their copy clean.

A crash can leave unreferenced blob files until the reconciler runs. The
offline archive preserves them with the rest of the directory; do not omit
blobs from the backup or delete files by guessing which keys are live.

For a container, stop it and wait for clean exit before detaching the data
volume. On Kubernetes, scale the workload to zero, wait for its pod to finish
cleanly and for the volume to detach, then snapshot the detached volume. Ensure
the orchestrator allows shutdown to finish rather than escalating to SIGKILL.
Snapshot the volume holding the **whole** data directory, not just one plane.
Restore its snapshot into a fresh volume before starting the workload.
See the [native container configuration](../../../crates/sparq-lws-core/README.md)
and [Helm persistence settings](../../helm-deploy/SKILL.md#use-persistence-and-private-images)
for the deployment configuration to restore alongside the volume.
