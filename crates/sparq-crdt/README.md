# sparq-crdt

<!-- internal-stub README for a publish = false crate. -->

Opt-in SPARQL-CRDT replication for sparq: the add-wins **replicated dataset
state** and its join, the bounded **canonical delta envelope**, **causal
summaries**, the **durable journal** with atomic snapshots, a crash-recovering
**`Replica`** that ties them together, **skolem IRIs** for blank nodes, and
**sync primitives** (hello handshake, missing intervals, stability frontier).

The normative text is the proposal draft `site/specs/sparql-crdt.typ`; design
background is in `research/sparql-crdt-gpt56-2026-07.md`. The SPARQL Update
compiler is not here yet, so the crate stays `publish = false` and claims
**no** conformance class. Nothing in the workspace depends on it: core builds
and bundles carry zero CRDT code.

Convergence evidence is in `tests/convergence`: an executable model written
from the proposal, a bounded exhaustive check of it, and generated schedules
that compare it with the real `Replica` at every step. It is not a proof.

[`formal/sparql-crdt-lean`](../../formal/sparql-crdt-lean/README.md) proves
convergence for a hand-written Lean model of the proposal draft. It does not
verify this crate, and the model awaits independent review.

API detail lives in rustdoc: `cargo doc -p sparq-crdt --open`.

License: MIT — see the workspace [LICENSE](../../LICENSE).
