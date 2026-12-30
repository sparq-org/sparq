---
name: sparql-crdt
description: "Replicate an RDF dataset between offline or multi-writer sparq instances with the opt-in sparq-crdt crate - an add-wins CRDT of quads with SPARQL Update evaluated once at the origin, canonical delta envelopes, a crash-recovering Replica, snapshots and relays. Use when several devices or servers edit the same RDF dataset without a coordinator, when turning a SPARQL Update into a concrete delta to send to peers, when writing a relay that stores and forwards envelopes, or when testing another SPARQL-CRDT implementation with the JSON fixtures. Not for serialisable transactions, access control, encryption, or SPARQL graph management (CLEAR, DROP, LOAD, COPY, MOVE, ADD)."
license: MIT
metadata:
  version: "0.1.0"
  homepage: https://github.com/sparq-org/sparq
---

# sparq-crdt — replicated RDF datasets

Each replica holds a full copy, edits it alone, and exchanges **envelopes** with peers. Replicas that
have incorporated the same envelopes show the same quads. The rules are in the proposal
[`site/specs/sparql-crdt.typ`](../../site/specs/sparql-crdt.typ); no conformance class is claimed yet.

```toml
[dependencies]
# Without the feature, for a replica or a relay that takes no SPARQL Update.
sparq-crdt = { path = "crates/sparq-crdt", features = ["origin-update"] }
```

The crate is `publish = false`. Without the feature it links no store and no engine.

## Choose a type

| You want to | Use |
|---|---|
| accept SPARQL Update and query the result | `OriginEvaluator` (feature `origin-update`) |
| accept changes that you already have as quads | `Replica` with `DatasetState::prepare` and `Replica::commit` |
| store and forward, or keep a backup | `Replica` |
| use your own storage or transport | `DatasetState`, `DeltaEnvelope`, `Journal`, `Snapshot`, `SyncHello` |
| evaluate SPARQL Update over such a state | `QueryView` (feature `origin-update`) and `LocalDelta::seal` |

## Open a replica

```rust,ignore
let mut origin = OriginEvaluator::open(
    dir,                                            // one directory per replica, locked while open
    ReplicaId::new(random_16_bytes)?,               // unique for ever
    Admission::new(DatasetId::new(dataset_iri)?, epoch),
    Limits::default(),
    SkolemBase::new("https://example.org/.well-known/genid/")?, // the same for all origins
)?;
```

**Never copy a replica directory and open both copies, and never restore one from an old backup
under the same `ReplicaId`.** Both would mint the same dots for different quads. Take a new identifier
and join a peer's snapshot. `CrdtError::UncertainLineage` reports the cases a replica can notice. It
can also mean that some origin forged a removal; the remedy is the same.

## Update and query

```rust,ignore
let envelope = origin.update(request, Some("order-4711"), &QueryBudget::unlimited())?;
let result = origin.query("SELECT * { ?s ?p ?o }", &QueryBudget::unlimited())?;
```

- `query` refuses `SERVICE`, so nothing leaves the machine. `sparq_engine::query(origin.graph(), …)`
  does not: with the engine's `service` feature it sends rows to the endpoint that the query names.

- A request is one envelope: all its operations take effect or none. `None` means it had no effect
  and there is nothing to send. With a key, a request without effect still commits an empty envelope.
- The origin resolves `IRI("x")` and `URI("x")` using the base in scope for each operation.
  A `BASE` after `;` applies from that point onward.
- The **key** makes a retry safe: the same request under it returns the first envelope, byte for byte,
  also after a restart or when history was pruned. Another request under it is
  `UpdateError::KeyReused`. Keys are kept until `retain_keys` drops them.
- After `UpdateError::Crdt(CrdtError::Io(_))` it is unknown whether the request was committed. The
  evaluator refuses more updates: open it again and retry under the same key.
- Blank nodes become IRIs under the skolem base. A client may use such an IRI later, and no other IRI
  under that base.
- `UpdateError::Refused`: graph management, `LOAD`, `SERVICE`, RDF 1.2 terms, or an IRI under the skolem base
  that was never minted. Replace `CLEAR GRAPH <g>` by `DELETE WHERE { GRAPH <g> { ?s ?p ?o } }`; quads
  a peer adds meanwhile survive it.
- `CrdtError::Oversized`: the effect does not fit an envelope under `Limits`. Split the request, or
  raise `Limits` at every replica and relay.
- `CrdtError::AtCapacity`: the request is fine, but the replica's state would outgrow `Limits`.
  Nothing changed. Remove quads or raise `Limits` everywhere, then try again.

Use `origin.receive` and the other methods of `OriginEvaluator` for everything that changes the
replica: they keep `graph()` in step.

### Without a `Replica`

If you keep the state and the envelopes yourself, use the parts that `OriginEvaluator` is made of:

```rust,ignore
let mut view = QueryView::new(&state);
let id = EnvelopeId::new(replica_id, next_sequence)?;
let context = EvaluationContext { envelope: &id, admission: &admission, skolem: &base, limits: &limits };
let delta = view.evaluate(&state, request, context, &budget, |id| my_store.envelope_bytes(id))?;
if delta.is_empty() && idempotency_key.is_none() {
    return Ok(None);                    // no effect: commit nothing
}
let envelope = delta.seal(&state, &admission, &id, last_counter, &limits)?;
my_store.append(&envelope.encode())?;   // durable before anyone else sees it
state.apply(&envelope)?;
view.follow(&state, &envelope);
```

You then answer for what `Replica` otherwise guarantees: never use an `id` for two different
envelopes, and never mint a dot twice. If the state can lose envelopes that were sealed before, pass
the largest dot counter this replica has ever used as `last_counter`; otherwise pass 0. A request
without effect commits no envelope, unless it has an idempotency key. After any
change of the state other than `apply`, build the view again. `AtCapacity` is a check of `Replica`
only.

## Exchange envelopes

```rust,ignore
replica.receive(&bytes)?;                                 // any order, any number of times
let missing = replica.serve_missing(&peer_frontier, 100)?; // canonical bytes, as first committed
```

Send `replica.frontier()` to a peer, for example in a `SyncHello`, and it answers with
`serve_missing`. If the peer still lacks envelopes after that, they were pruned or belong to an
earlier epoch: send it `replica.snapshot()?.encode()` and it calls `Snapshot::decode` and
`join_snapshot`.

- `CrdtError::AtCapacity` from `receive` or `join_snapshot` means "not now". Do not drop the envelope
  or blame the sender: nothing changed, it is not in `frontier()`, and it can be offered again.
  What makes room: the missing envelopes for everything to do with gaps, removals for visible quads,
  or higher `Limits`. If the missing envelopes cannot be had, join a peer's snapshot.
  Waiting may not help after an origin forged removals of dots that nobody minted: evict it, raise
  `Limits::max_envelope_bytes` everywhere (`max_clock_entries` if they name unknown replicas), and
  join snapshots.
  Deliver each origin's envelopes in sequence order, as `serve_missing` does: a replica takes them only
  up to `MAX_SEQUENCE_GAP` past the origin's unbroken run.
- Use the **same `Limits` at every replica**. One with higher limits may build envelopes that its peers
  reject for good. To raise a limit, stop committing, raise it everywhere, then go on.
- Any other error is a rejection of that input, except `CrdtError::Io`, after which the replica has to
  be reopened.
- Authenticate and authorise the sender **before** `receive`. The crate checks form and causality, and
  assumes honest peers.
- Forward bytes unchanged. An envelope has exactly one valid serialisation.
- `checkpoint(&covered)` drops history. Pass what every peer has, or `CausalSummary::new()` to keep all.
  Pass a gapless run per origin: pruning around gaps is limited, and `AtCapacity` then means that
  nothing was pruned. Call it on the `OriginEvaluator` if there is one: after pruning its directory
  through a plain `Replica`, it may be unable to tell whether the last key was committed, and `open`
  then fails, naming the file and the key. The way out is to delete `requests.log`. That forgets
  **every** key, so a late retry of any earlier request runs again: do it only when none can come.

## Change the membership

All replicas move together with `advance_epoch(new)`. Envelopes of an earlier epoch are then refused.
If a peer missed a few of yours, `reissue(&id)` commits their effect again under the new epoch. If it
missed many, it must join a snapshot of a replica that has them: the originals leave a gap in your
sequence there, and once they and everything you committed later, copies included, exceed
`MAX_SEQUENCE_GAP`, it refuses the rest, new edits too.

## What it does not give you

- No serialisable transactions. `WHERE` sees the local copy, and concurrent requests both take effect.
  Invariants such as "at most one value" can break in the merge; repair them in the application.
- No access control, no authentication, no encryption.
- An empty named graph does not exist, so it cannot be created or preserved.

## Test another implementation

[`crates/sparq-crdt/tests/fixtures`](../../crates/sparq-crdt/tests/fixtures/README.md) has JSON cases
per conformance class (replica, relay, origin-evaluator). The expected values follow from the
specification, not from this crate.
