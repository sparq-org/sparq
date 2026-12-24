# SPARQL-CRDT convergence in Lean 4

A hand-written model of the replicated dataset in the
[SPARQL-CRDT draft](../../site/specs/sparql-crdt.typ), with proofs of its
convergence claim `CRDT-SEC-2`. Lean checks the proofs about the model. The model
has had no independent human review, and nothing here verifies Rust code.

Run `lake build` in this directory with Elan on PATH. The project pins Lean
4.24.0 and uses only its standard library. The build checks the proofs and the
[examples](Crdt/Examples.lean), prints the axioms of the main theorems, and fails
if any declaration in the project's modules depends on more than `propext`,
`Classical.choice` and `Quot.sound`. An `example` is checked but leaves no
declaration, so this axiom check does not cover it.

## What is modelled

[State](Crdt/State.lean) takes quads and dots as arbitrary types. A state is a pair
of predicates: `live q d` for a dot in `store[q]` and `ctx d` for an observed dot.
`CRDT-JOIN-1` compares contexts by their denoted sets, so equality of these
predicates is the equality that it asks for. `join` transcribes its three terms.

[Context](Crdt/Context.lean) and [Store](Crdt/Store.lean) then give finite data for
the same states: a clock and a cloud, a map from quads to nonempty dot sets, and
the join over the union of the keys as the draft writes it. Finite maps and sets
are lists up to permutation.

## What is proved

| Draft | Theorems |
| --- | --- |
| `CRDT-STATE-1` | `join_wf` and `join_unique`: the join keeps live dots observed and each dot under one quad. `Rep.join_canonical` and `Rep.join_unique` do the same for the finite form; the first also covers normalised contexts and nonempty entries. |
| `CRDT-JOIN-1` | `join_assoc`, `join_comm`, `join_idem`, `join_bot`; `le_antisymm`, `le_trans` and `join_le_iff`, which makes the join the least upper bound; `le_iff`, which states the order by observations. |
| `CRDT-MUT-1` to `3` | `update_eq_sup`: the delta of an operation is the join of its `add` and `remove` fragments. `visible_update`: applied at its origin it deletes, then inserts. `insert_replaces`: an inserted quad is left with its new dots only. `update_replace`: also deleting an inserted quad changes nothing. `update_plain`: at the origin, suppressing the replaced dots changes neither the visible dataset nor the context. `mint_unique`: one dot per quad of a duplicate-free insertion list. |
| `CRDT-UPD-BATCH-1` | `batch`: joining the fragments of successive operations preserves the ordered result. |
| `CRDT-DOT-1` | `Reachable.agree`, `Reachable.unique`, `Reachable.next_unused`: see below. |
| `CRDT-WIRE-4` | `Reachable.wire_checks`: its dot checks accept every envelope of a replica that follows the draft. |
| `CRDT-SEC-2` | `convergence`: two finite histories with the same set of deltas give equal states, for any order, grouping, duplication or interleaved state joins. `convergence_seq` is the case of two delivery sequences and `convergence_visible` compares the datasets. `Reachable.converged` and `Reachable.quiescent` state it for running replicas. |
| `CRDT-INTENT-1` | `observed_remove` and `add_wins` in both orders, for an addition and a removal from any two snapshots. `removals`: concurrent removals suppress the dots of both, and by `join_idem` a repeated one adds nothing. `add_keeps`: an addition leaves dots live that its origin had not observed. `Reachable.visible_iff`: a quad is visible exactly when an incorporated delta adds it with a dot that no incorporated delta removes or replaces. |
| `CRDT-CTX-1` | `normalise_denote` and `normalise_normal`: one ordered pass preserves the denoted set and reaches normal form. `normal_unique`: that form is unique. `contains_iff`: `contains` is membership in the denoted set. |
| Refinement | `denote_join`: the computed join denotes the abstract join. `Rep.convergence`: the finite results coincide as maps and sets. `envelope_update`: the `adds` and `removes` of an envelope denote the delta of its operation. |

### Which invariants matter for what

The semilattice laws and `convergence` hold for all states, valid or not. For one
quad and one dot the join is a maximum in a linear order (`join_rank`).

Dot uniqueness is also preserved without a side condition linking the operands.
If they disagree about the quad of a shared live dot, the join drops the dot from
both (`collision`). A receiver that follows the draft does not perform that join.
It rejects the envelope (`CRDT-WIRE-4`), so its state could depend on the order of
arrival. The draft's convergence claim therefore does need dot uniqueness, as
`CRDT-SEC-1` assumes.

Agreement is derived for replicas that follow `CRDT-DOT-1`.
[System](Crdt/System.lean) models replicas that mint from a counter, may skip
values, and exchange deltas, snapshots and grouped fragments over a network that
may lose, repeat, delay and reorder them. An operation may be evaluated against an
earlier state than the one it commits to; `Reachable.operate_live` gives its
effect. In every reachable system, a state agrees with every other state and every
fragment in transit on the quad of a live dot. The next dot of a replica is
unknown everywhere.

`Reachable.wire_checks` shows that the dot checks of `CRDT-WIRE-4` never reject the
envelope of such a replica, whichever replica receives it and however late. Its
added dots belong to the origin and are not in the basis, its removed dots are in
the basis, no dot has two quads within the envelope, and no added or removed dot is
live at the receiver under another quad. The other checks of `CRDT-WIRE-4` concern
encoding, identity and epochs, which the model does not have.

### Replacement and delivery order

An addition lists the dots that it replaces. `update_plain` compares this with an
addition that lists none, and only at the origin. Elsewhere the two can differ:
in the `late` example a replica receives the second addition of a quad, removes the
quad and then receives the first addition. The quad stays absent, but would come
back if the second addition had not listed the first one's dot.

## What is not covered

* Rust code. No theorem or extraction links the model to `sparq-crdt`. Only
  testing can compare the two.
* RDF terms, skolemisation, evaluation of `WHERE` clauses and the envelope and
  snapshot byte formats. An operation starts from its concrete quad sets.
* Faults outside `CRDT-SEC-1`: a replica that reuses dots, builds other deltas or
  resumes with a lost counter. `System` has no crash step and no step that rejects
  a fragment. Durable storage is assumed, and a new replica identifier is an
  unused member of `R`. Counters are unbounded.
* Delivery itself. `quiescent` assumes that every delta has arrived. It does not
  show that a protocol makes it arrive.
* Membership epochs, causal stability, journal frontiers and pruning.
