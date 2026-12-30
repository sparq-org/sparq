# sparq-e2ee-sync

The client of the E2EE-NG profile: it keeps a replica of one encrypted RDF branch, syncs it
through an untrusted broker or a Solid pod, and answers SPARQL queries locally. Internal to the sparq
workspace and opt-in (`publish = false`, not a default member).

> **No security guarantee: research-grade and externally unaudited (`sq-qhy4`).** What
> follows is what the code is designed and tested to do, not a proof. Who learns what is in the
> [disclosure statement](https://sparq.jeswr.org/surface/encrypted-sync/#disclosure).

## 🚀 Quickstart

```rust
use sparq_e2ee_ng::capability::Validity;
use sparq_e2ee_ng::ids::Epoch;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig, MemoryTransport};
use sparq_e2ee_sync::{BranchKeys, Client, Connection, Invitation, MemoryStore, Settings};
use sparq_engine::QueryBudget;
use std::sync::{Arc, Mutex};

// The admin makes up a branch, and invites each member over a channel that is secret and
// shows whom it comes from.
let keys = BranchKeys::generate(["alice"], Validity { not_before: 0, not_after: 2_000 })?;
let kept = keys.encode(); // where the admin keeps other secrets
let (alice, bob) = (keys.writer("alice")?, keys.reader(Epoch::ZERO)?);
let bob = Invitation::decode(&bob.encode())?;

let budget = QueryBudget::unlimited();
let mut a = Client::open(MemoryStore::default(), alice.branch, &alice.access, Settings::default())?;
let mut b = Client::open(MemoryStore::default(), bob.branch, &bob.access, Settings::default())?;
a.update("INSERT DATA { <urn:a> <urn:knows> <urn:b> }", &budget)?;

let now = 1_000; // unix time
let broker = Arc::new(Mutex::new(Broker::new(BrokerConfig::default())?));
for client in [&mut a, &mut b] {
    let link = MemoryTransport::connect(broker.clone(), move || now)?;
    let report = client.sync(&mut Connection::open(link, Default::default())?, now)?;
    assert!(report.complete);
}

let answer = b.query("SELECT ?who { ?who <urn:knows> <urn:b> }", &budget)?;
assert_eq!(answer.result.rows.len(), 1);
assert_eq!(Some(&answer.at), a.frontier()); // what the result is current at
assert!(answer.gaps.is_empty());            // nothing is known to be missing
# Ok::<(), Box<dyn std::error::Error>>(())
```

## ✨ Features

- **Sync.** `Client::sync` fetches what the broker has and publishes what it lacks. Only
  commits signed by a publisher of their epoch count, whatever the broker sends. A broker that
  hides, repeats, reorders or invents data changes no result; what a member's commit or signed
  announcement names and is not here is in `Gaps`. A broker that hides a commit nobody refers
  to leaves no trace. A broker that lost everything gets the current epoch back from any
  publisher; commits of earlier epochs are not uploaded again.
- **Query.** The sparq engine runs over the local dataset and never waits for a broker. Each
  answer names its epoch and frontier. `query` and `update` refuse `SERVICE` and `LOAD`, however the
  engine was built. Entry points that you call on `Client::graph` do not refuse `SERVICE`.
- **Without blocking.** While `Client::sync_async` waits for an `AsyncTransport`, the client
  answers queries and takes edits. It publishes nothing that a slow `Store` did not write yet.
- **Edit.** A SPARQL Update is evaluated once, here, and becomes the quads it deletes and
  inserts. It is stored before it counts, and it counts before it is published.
- **Members.** `BranchKeys` has all keys of a branch and makes an `Invitation` for each member.
  Neither they nor invitations are ever in a store.
- **Epochs.** `BranchKeys::begin` removes and admits members. `lost_writes` lists the latest attempt
  at each outstanding edit. Only `reissue_lost` makes it again. New members can start from a
  `HistoryRekeyed` snapshot, which members with the history compare with it
  (`SyncReport::wrong_snapshots`). If two devices of the admin began competing epochs, members
  end up in the same epoch once they have access to both.
- **Old history** goes if `Settings::prune` is set: once an epoch begins with a snapshot that this client
  made or found right, it replaces what came before. Own edits stay.

### What is stored, and what is not

- **On disk** (`FileStore`): the commits as they were sealed, the ids of the repository, the
  branch and this replica, the admin's public key, which of this client's commits replace
  earlier ones, in how many quads a snapshot is wrong, and where a pruned history starts. The directory also reveals the order of local writes and commit sizes and times.
- **Never on disk: keys.** `Client::open` needs all access again each time, from wherever the
  application keeps it. An own commit whose epoch has no access is an error.
- **In memory only:** the dataset in plaintext, and query results. Opening a store replays all
  commits. The dataset is not erased when it is dropped.
- An opened store has the dataset and lost writes that it had before. Copies of a commit that
  somebody sealed again are stored only if other commits build on them.
- Run only one copy of a store and sync a restored backup before editing. When the client
  detects a shared replica id, `reissue_lost` uses a new id and fresh dots for adds. Removals
  name all dots that an add has had, also after a restart. Shared dots must be live for the
  same quad to be removed. Check both `lost_writes` and `Gaps::skipped` after syncing.

### Limits

- Access to an epoch closes the one before it. So give it out only after the transition was synced:
  if the transition is lost, open the other stores without that access, and begin the epoch again.
- The history of an epoch that goes on is always kept. To end it, an admin can begin one with the
  same members. A pruned store that learns late that another epoch won waits for a snapshot of that one.
- A joining member relies on the admin's snapshot for what came before it. Only others can tell whether
  it is right: `Client::started_from` names the commit to ask them about.
- A branch takes edits under at most 4096 replica ids. Each store has one, and gets another
  when it edits after an edit was lost, or after it was copied or restored.
- Every edit is one commit, published at the next sync. The broker sees when and how much.
- Members see which replica made which edit. IRIs that stand for blank nodes contain the ids of
  the repository, the branch and the replica, so mind where you export them to.
- Validity is checked against the `now` that the caller passes to `sync`; it does not affect
  reading what is already here.
- `sync` pins the topic it writes to. If somebody else opened the topic first, the broker
  refuses the grant, which `SyncReport::refused` reports.
- For `wasm32-unknown-unknown` it needs the feature `browser` (random numbers and clock), better
  without the default feature `parallel` (threads). The store, the WebSocket and the JavaScript API
  for a browser are in [`packages/e2ee-sync`](../../packages/e2ee-sync/README.md).

## 📚 Learn more

[`skills/e2ee-ng/SKILL.md`](../../skills/e2ee-ng/SKILL.md) for use,
[a Solid pod in the place of the broker](../../skills/e2ee-ng/references/pod-relay.md), and the [design](../../research/e2ee-nextgraph-variant-gpt56-2026-07.md) (§6, §8.5).

## License

[MIT](../../LICENSE).
