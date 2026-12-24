# SPARQL-CRDT conformance fixtures

Cases for any implementation of [`site/specs/sparql-crdt.typ`](../../../../site/specs/sparql-crdt.typ),
as plain JSON. `manifest.json` lists the files by conformance class:

| Class | Needs |
|---|---|
| `replica` | accepting envelopes, joining a snapshot, moving to a later epoch |
| `relay` | accepting envelopes, the frontier, serving what a peer lacks, pruning. Some cases also join a snapshot, move to a later epoch or compare the dot store |
| `origin-evaluator` | SPARQL Update requests |

`tests/fixtures.rs` runs them against this crate. Passing them is a condition for claiming a class
(`CRDT-TEST-1`, `CRDT-TEST-2`), not a proof of conformance.

## A fixture

| Member | Meaning |
|---|---|
| `id`, `families`, `requirements` | name, the families of `CRDT-TEST-1/2` and others it belongs to, the clauses it tests |
| `why` | how the expected values follow from the clauses |
| `dataset`, `epoch`, `skolemBase` | the setting all replicas start in |
| `replicas` | the replicas, each new and empty: name → identifier |
| `envelopes` | name → envelope. Its canonical bytes are its RFC 8785 serialisation |
| `steps` | what happens, in order |

Dots, clocks, clouds and envelopes are written as on the wire. A `store` maps each visible quad to
its live dots.

| Step | Action and expectation |
|---|---|
| `receive` | give `envelope`, or the literal `bytes`, to `at`. `outcome` is `applied`, `duplicate` (known, no change) or `rejected` (refused, no change) |
| `everyOrder` | for each permutation of `envelopes`: a new replica receives them, each one twice, and ends with this `store`, `context` and `frontier` |
| `state` | every replica in `at` has exactly this `store`, `context` and `frontier`. Without `context`, all of them have the same one |
| `restart` | close the replica and open it again from its durable storage |
| `join` | export the state of `from` and join it into `into` |
| `advance` | move `at` to a later membership `epoch` |
| `frontier` | the journal frontier of `at` |
| `prune` | `at` checkpoints and drops the envelopes in `covered` |
| `serve` | `at` hands a peer with frontier `known` exactly these envelopes, in any order. `complete` is false if the peer still needs a snapshot |
| `update` | see below |

Beside its action a rejected or refused step may have `because`, the reason, for the reader.

`update` runs `request` at `at`, under the idempotency key `key` if there is one:

- With `envelope`, that is the adds and removes of the one envelope committed, in any order. Its
  `basis` is the context of `at` before the request, and `as` names it for later steps.
- With `envelope: null`, nothing is committed.
- With `outcome: "refused"`, nothing changes.
- With `retryOf`, the result is the named envelope, byte for byte, and nothing changes.

The origin chooses fresh dots and skolem IRIs, so an `update` names them with placeholders. Match
the adds in any order such that each new `{{name}}` stands for one value and no two names stand for
the same. A placeholder in a quad is a skolem IRI in angle brackets, under `skolemBase`; one in the
place of a dot is a dot of `at` that is not in `basis`. Later steps refer to the values.

## Where the expected values come from

They were worked out by hand from the specification, before this crate was run on them, and are not
its output. If an implementation disagrees with a fixture, the text decides.

- **Stores and contexts** follow from the set equations of `CRDT-STATE-2` and `CRDT-JOIN-1`. A dot
  stays live if every side that knows it still shows it. The context is the union of all dots of
  the envelopes, added and removed, and the frontier is the union of their identities.
- **Clock and cloud** follow from `CRDT-CTX-1`: the clock is the contiguous prefix from 1, the cloud
  the rest.
- **Canonical and refused bytes** follow from `CRDT-WIRE-2`, `-3` and `-4`: one valid text, and one
  deviation at a time.
- **Envelopes of a request** follow from the SPARQL 1.1 Update semantics of the request on the small
  dataset shown, then from `CRDT-MUT-1` to `-3`: a fresh dot for each inserted quad, every dot of
  each deleted or replaced quad removed.
- **Refusals** are the forms and terms that `CRDT-SCOPE-1`, `CRDT-SCOPE-2` and `CRDT-BNODE-3`
  exclude.

`why` gives the particular argument for each case.
