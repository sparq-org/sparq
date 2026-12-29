# sparq-crdt

**Offline-first replication of RDF datasets** for sparq, after the proposal
[SPARQL-CRDT](../../site/specs/sparql-crdt.typ). Each replica edits its own copy, and copies that
have received the same changes show the same quads, in whatever order the changes arrived. An
insertion wins over a deletion that did not see it.

An **opt-in** crate: `sparq-core` and `sparq-engine` do not know it, and by default it links neither.

## 🚀 Quickstart

Two replicas that accept SPARQL Update (feature `origin-update`):

```rust
use sparq_crdt::{Admission, DatasetId, Limits, OriginEvaluator, ReplicaId, SkolemBase};
use sparq_engine::{query, QueryBudget};

let (dir_a, dir_b) = (tempfile::tempdir()?, tempfile::tempdir()?);
let open = |dir: &tempfile::TempDir, id: &[u8]| {
    OriginEvaluator::open(
        dir.path(),
        ReplicaId::new(id)?, // unique, and never used again for another directory
        Admission::new(DatasetId::new("https://example.org/notes")?, 0),
        Limits::default(),
        SkolemBase::new("https://example.org/.well-known/genid/")?,
    )
};
let (mut a, mut b) = (open(&dir_a, b"a")?, open(&dir_b, b"b")?);

// Evaluated once, here. The envelope names the quads and says nothing of the request.
let insert = "INSERT DATA { <http://e/n1> <http://e/status> 'open' }";
let envelope = a.update(insert, None, &QueryBudget::unlimited())?.unwrap();
b.receive(&envelope.encode())?;

// Both change it while offline, then exchange envelopes in any order.
let close = "DELETE { ?n <http://e/status> 'open' } INSERT { ?n <http://e/status> 'done' }
             WHERE { ?n <http://e/status> 'open' }";
let from_a = a.update(close, None, &QueryBudget::unlimited())?.unwrap();
let from_b = b.update(insert, None, &QueryBudget::unlimited())?.unwrap();
a.receive(&from_b.encode())?;
b.receive(&from_a.encode())?;

let statuses = "SELECT ?s { ?n <http://e/status> ?s } ORDER BY ?s";
assert_eq!(query(a.graph(), statuses)?.rows, query(b.graph(), statuses)?.rows);
assert_eq!(query(a.graph(), statuses)?.rows.len(), 2); // 'done' and the concurrent 'open'
# Ok::<(), Box<dyn std::error::Error>>(())
```

Replicas and relays that never evaluate a request use `Replica`, without the feature.

## ✨ Features

- **`Replica`** — the replicated dataset in one locked directory: receive envelopes in any order and
  any number of times, commit local changes, serve a peer what it lacks, exchange snapshots, drop old
  history, move to a later membership epoch. It recovers from a crash.
- **`OriginEvaluator`** (`origin-update`, off by default) — a `Replica` that takes SPARQL 1.1 Update.
  `INSERT DATA`, `DELETE DATA` and `DELETE`/`INSERT … WHERE` become one atomic envelope per request.
  Each operation resolves relative strings in `IRI()` and `URI()` against its own `BASE`.
  Blank nodes become skolem IRIs. A request repeated under its idempotency key returns the first
  envelope, also after a restart. `graph()` is a `sparq_core::Graph` that follows every change, and
  `query` evaluates on it without ever contacting another endpoint.
  `QueryView` and `LocalDelta::seal` are the same without a `Replica`, for other kinds of storage.
- **`DeltaEnvelope`** — the wire form: canonical JSON with one byte representation, and a decoder that
  checks sizes, dataset, epoch and dots, and rejects rather than repairs.
- **The parts** — `DatasetState` (the join), `CausalSummary`, `Journal`, `Snapshot`, `SyncHello`,
  `StabilityTracker`.

### Limits

- `LOAD`, `CLEAR`, `DROP`, `CREATE`, `ADD`, `COPY`, `MOVE`, `SERVICE` and RDF 1.2 terms are refused. To empty a
  graph, use `DELETE WHERE { GRAPH <g> { ?s ?p ?o } }`, which removes the quads this replica sees.
- An envelope has to fit `Limits`, and so does a request's effect. Give all replicas the same ones,
  and split a bulk load into several requests.
- Replicas agree on quads, not on application rules: two offline edits can each respect "one status
  per note" and together break it, as above.
- Peers are assumed honest. Authenticate and authorise envelopes before `receive`. Nothing is
  encrypted.
- Requests are not serialised between replicas, and `WHERE` sees the local copy only.

### Evidence

`tests/convergence` checks an executable model exhaustively within small bounds and compares the
crate with it on generated schedules. `tests/origin_update.rs` compares random requests with the
engine's own update. [`tests/fixtures`](tests/fixtures/README.md) holds conformance cases as JSON for
any implementation. This is evidence, not a proof, and the crate claims no conformance class.

[`formal/sparql-crdt-lean`](../../formal/sparql-crdt-lean/README.md) proves convergence for a
hand-written Lean model of the proposal. It does not verify this crate, and the model awaits
independent review.

## 📚 Learn more

- [`skills/sparql-crdt/SKILL.md`](../../skills/sparql-crdt/SKILL.md) — how to use it, by task.
- [`site/specs/sparql-crdt.typ`](../../site/specs/sparql-crdt.typ) — the normative proposal.
- `cargo doc -p sparq-crdt --all-features --open` — the API.

`publish = false`: the crates.io set is a deliberate list ([`docs/release.md`](../../docs/release.md)).

## License

MIT, as the rest of the workspace.
