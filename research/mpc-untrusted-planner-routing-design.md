<!-- The untrusted-planner → MPC-routing seam: how sparq-fedplan source selection + a
disclosed/hidden partition feed the sparq-mpc pipeline WITHOUT the cryptographic layer trusting
the plan for soundness. First written 2026-06-19 as a design for review; greenlit via issue #755.
See the decision log under the Status line for what has landed in crates/sparq-fedplan-mpc/. -->

# The untrusted-planner → MPC-routing seam (federated source selection + disclosed/hidden partition)

**Status:** Deep-research design record — **greenlit and PARTLY IMPLEMENTED** (see the
decision log below). *Originally* filed as a doc-only proposal for the maintainer, not a
fait accompli. Date: 2026-06-19; §9 Q3 and Q4 decided 2026-12-24
([#4853](https://github.com/sparq-org/sparq/issues/4853)); Q3 is implemented up to its proof step, Q4
is design only. Parent epics: **sq-pwr** (MPC over federated SPARQL with ZKP of correctness
+ attested-source derivation), **sq-0jsc** (MPC research track).

> ## Decision log — [issue #755](https://github.com/sparq-org/sparq/issues/755)
>
> #755 held implementation pending a greenlight plus the two structural choices of §9.
> Both are now **RESOLVED as recommended**, and the resolution is recorded here so this
> record stops presenting as open a question the shipped code has already answered:
>
> 1. **§9 Q1 — crate vs feature → the STANDALONE CRATE (§7 Option (A)).** `sparq-fedplan-mpc`
>    is a workspace member (`publish = false`), *additionally* behind its own `fedplan-mpc`
>    cargo feature which is **OFF by default**; the default build compiles an empty crate and
>    pulls in neither upstream, and neither `sparq-fedplan` nor `sparq-mpc` gains a dependency
>    on the other. Evidence: `crates/sparq-fedplan-mpc/Cargo.toml`.
> 2. **§9 Q2 — disclosure posture → DEFAULT-DENY**, in the two-layer shape the code actually
>    took (the question was posed as a binary; the answer is not):
>    * **Descriptor / predicate layer — default-deny, no exceptions.** A predicate is `Private`
>      unless its source *explicitly* marks it `Public`; `SourcePrivacyDescriptor::deny_all`
>      discloses nothing, and an operator is routed `Disclosed` only when **every** operand is
>      disclosable and **every** contributing source opted it in (the most-private source wins).
>      Evidence: `crates/sparq-fedplan-mpc/src/privacy.rs`, `…/src/routing.rs`.
>    * **Global-IRI layer — the convention-#6 shortcut survives as the DEFAULT policy.**
>      `RoutingPolicy::Default` discloses a global-IRI operand unconditionally (the cheap,
>      demo-matching route); `RoutingPolicy::Strict` is the §5 "hide even a public term" knob,
>      under which a global IRI is disclosed only when no contributing source marks its
>      predicate private. Evidence: `routing::operand_disclosable`.
>
> **Landed since** (each its own bead, all opt-in, none in the default build): Phase 1
> `sq-2q1x`, Phase 2 `sq-fix4`, Phase 3 `sq-i1wh2`, Phase 4 `sq-pwr.2`, Phase 6 `sq-pwr.3` +
> `sq-xkrt`, and Phase 5 **without its proof step**: the plan commitment with a fail-closed
> re-validation (5a, `sq-1fo4`) and the signed binding (5b, #4853). The binding into a collaborative
> proof (5c) is deferred. Nothing in Phase 5 claims soundness.
> See §8 for the per-phase status and `crates/sparq-fedplan-mpc/README.md` for the honest
> boundary.
>
> **Decided 2026-12-24** (reasons in §9; the signed part of 3 is built, 4 is not):
>
> 3. **§9 Q3 — the plan binds in the run terms**, as parameters of the query digest, before any
>    input is committed. Every holder and the verifier recompute the plan. A later proof makes its
>    statement about the query and *all* roster holders, never about the plan alone.
> 4. **§9 Q4 — access control is out of scope here.** Each holder applies its own policy with
>    `sparq-solid`, on its own machine, and takes part whatever the policy says.
>
> **The audit posture is unchanged by any of this.** Everything landed is *plumbing* —
> source selection, a combination prune, a disclosed/hidden partition, and leakage
> accounting + a plan-time policy gate. It performs no MPC and runs no privacy-bearing
> cryptographic logic. The MPC estate remains research-grade, honest-majority **semi-honest
> only**, and **NOT externally audited**: the accredited-cryptographer sign-off (`sq-qhy4`)
> and the collaborative-coZK re-audit (`sq-9hrn`) are pending. Nothing shipped under this
> record claims soundness or privacy, and the privacy-bearing Phase 5 stays gated on those
> audits.

**The one-paragraph thesis.** The MPC estate already has a *hand-built* per-query routing
record — `sparq-mpc::pipeline::FederatedQuery` / `Routing` / `OperatorRouting` — whose own
docstrings call it *"the (untrusted, §4.1) planner's output, made into typed data."* But there
is **no planner that produces it**: it is constructed by hand for the four-flatmates demo, and
the mature cost-based federation planner (`sparq-fedplan`: `select_sources`, `plan_bgp`,
`SourceDescriptor`) has **zero** knowledge of MPC, while `sparq-mpc` has zero reference to
`sparq-fedplan`. This record fills the seam between them: an **untrusted** planner that
(a) selects which sources hold which patterns, and (b) partitions every operator into a
*disclosed* (recompute-in-the-clear) vs *hidden* (run-in-MPC) route — feeding the existing
`OperatorRouting` — while the cryptographic layer trusts the plan for **neither soundness nor
the leakage bound**. It surveys the relational-MPC planning line (Conclave / Senate / SMCQL /
Secrecy / ORQ) that already solved the cleartext/secure split for SQL, maps it onto sparq's
RDF-specific conventions (global-IRI join keys, no-proof-of-revealed-properties), and recommends
a **new opt-in glue crate** `sparq-fedplan-mpc` rather than coupling either existing crate.

---

## 1. Why this is a gap (the inventory, honest)

The MPC/ZK estate under `research/` is large and current. Before proposing anything, the
relevant existing records and what each *does* cover:

- [`mpc-zkp-research-and-architecture.md`](./mpc-zkp-research-and-architecture.md) — the
  four-guarantee framing, the six-step protocol flow, and §4.1's explicit decision to treat
  the **planner / coordinator as UNTRUSTED** ("its plan is an input the cryptographic layer
  must not have to trust for soundness"). It *names* the stance but does not specify the
  planning **algorithm**, the source-selection step, or how the untrusted plan is reconciled
  with leakage.
- [`mpc-sparql-capability-matrix.md`](./mpc-sparql-capability-matrix.md) — the per-operator ×
  per-configuration capability tiers and the disclosed/hidden two-regime split (its §1.3). It
  resolves *what each operator costs* in MPC, not *who decides which regime each operator takes
  for a given query over a given set of sources*.
- [`mpc-security-models-and-benchmarks.md`](./mpc-security-models-and-benchmarks.md) — cites
  the relational-MPC planning line (Conclave hybrid MPC+cleartext, Senate's
  party-subset decomposition planner, SMCQL split-execution) as **lessons for sparq's
  planner**, and §6.1 explicitly calls decomposition+planning "directly relevant to sparq's
  untrusted-planner stance." It catalogues the prior art but stops at "lessons" — it does not
  turn them into a sparq planning design.
- [`federation-client-design.md`](./federation-client-design.md) — the full `sparq-fedclient`
  design (capability discovery, source-type abstraction, cost-based pushdown, streaming
  operators). Its only mentions of MPC/ZK are a disclaimer (the ZK/MPC estate is "irrelevant"
  to the federation measurement) and listing `sparq-mpc` as a sibling opt-in crate. **It is
  deliberately MPC-agnostic.**
- [`feature-research-federation.md`](./feature-research-federation.md) — flags exactly this
  seam as undecided. It lists **Z1** (proposed MPC/ZK federation, impact 5, effort Large,
  `ambiguous-ask-user`),
  **B7** (access-control-aware source skipping, "the natural seam for sparq's ZK/MPC privacy
  track"), and **Z2** (char-set-driven source selection). All three are marked needing a
  maintainer decision; **none has a design record.**

**Code ground truth (verified against `main`, 2026-06-19):**

- `sparq-mpc` has **no** dependency on, or reference to, `sparq-fedplan` or `sparq-fedclient`
  (`grep` for `sparq_fedplan` / `sparq_fedclient` in `crates/sparq-mpc/` returns nothing).
- `sparq-mpc::pipeline::FederatedQuery` is documented as the untrusted planner's output, but is
  hand-constructed per call; `Routing { Disclosed | Hidden(OperatorClass) }` and
  `OperatorRouting { operator, routing }` exist and are surfaced in `FederatedResponse::routing`
  for auditability — but **the routing is chosen by the caller**, with no algorithm deriving it.
- `sparq-fedplan` exposes `select_sources(bgp, &[SourceDescriptor]) -> Vec<PatternSources>`,
  `plan_bgp(...)` (cost-based join-tree planning), and `SourceDescriptor` (predicate/class/
  char-set partitions, `may_hold_authority`, `star_cardinality`) — a complete classic federated
  source-selection + join-ordering surface, with **no awareness** that a pattern might be
  private or that an operator might need to run under MPC.

So the seam is real, code-grounded, and the brief's flagged "federation-pushdown-under-MPC
question" lands here. **This is a genuine uncovered gap**, not a re-derivation. Everything the
existing records cover (the operator costs, the security taxonomy, the attestation interim) is
*downstream* of a routing decision that nothing currently makes.

---

## 2. Problem framing

### 2.1 What the seam must produce

Given a federated SPARQL query `Q`, a fresh verifier challenge `N`, and a set of holder sources
each with a `SourceDescriptor` plus a *privacy descriptor* (which predicates/columns are
private), produce a **typed plan** that the existing `sparq-mpc` pipeline can consume:

1. **Source selection** — for each triple pattern, which sources can answer it (the classic
   `select_sources` job), restricted by what each source is *willing and authorised* to expose.
2. **A per-operator routing** — the `Vec<OperatorRouting>` the pipeline already accepts: each
   operator tagged `Disclosed` (verifier/holder recomputes in the clear) or
   `Hidden(OperatorClass)` (runs under MPC). This is the load-bearing RQ2a "disclosure
   minimisation" decision (architecture §4.3 step 3), today made by hand.
3. **A declared leakage envelope** — the set of facts the chosen routing reveals (join keys,
   result cardinality, which-source-contributed, etc.), so the relying party can *see and
   accept* the cost-vs-leakage trade before the query runs (the Conclave lesson: a leak-for-
   speed choice must be a **declared bounded leak**, never an implicit one).

### 2.2 The two hard constraints the planner must respect

- **C-A — the plan is UNTRUSTED for soundness.** The cryptographic layer must verify the result
  is correct *regardless of whether the plan was honest*. A malicious or buggy planner that
  drops a source, mis-orders a join, or mis-routes an operator must at worst produce a
  **wrong-but-rejected** or **less-private-but-still-correct** answer — never a *forged-accepted*
  one. (Architecture §4.1; the `pipeline` already re-checks the disclosed-key join independently
  and anchors on a differential-vs-union-store test, so the mechanism exists single-query — the
  gap is generalising it to arbitrary planner output.)
- **C-B — the plan is ALSO untrusted for the leakage bound, but here trust is unavoidable in
  part.** Routing an operator `Disclosed` *reveals* its operands; a dishonest planner can leak
  more by over-disclosing. Soundness (C-A) is unaffected, but *confidentiality* is. The honest
  resolution: the **disclosure decision is the holders' / verifier's to make and ratify, not the
  planner's to impose.** The planner *proposes* a routing + its leakage envelope; each holder
  **independently re-derives** whether the proposed `Disclosed` route for its own data is
  consistent with its private-column policy, and **refuses** (fail-closed) if the plan tries to
  disclose something the holder marked private. The verifier sees the declared envelope and can
  reject a plan that leaks more than its policy allows.

These two constraints are *the* reason this cannot be folded into `sparq-fedplan` (which assumes
a trusted local cost model) nor into `sparq-mpc` (which should stay a primitive/protocol crate,
not a query optimiser). It is genuinely a third concern.

---

## 3. Prior art (what the relational-MPC line already solved)

The cleartext/secure split for *SQL* analytics is a mature line. sparq's contribution is the
RDF/SPARQL-specific reframing (global-IRI join keys, no-proof-of-revealed-properties,
attested sources) — **not** the split idea itself, which it should borrow honestly.

- **SMCQL (PVLDB'17)** — the original *split-execution* idea: a query is partitioned into a
  public slice run in plaintext and a secure slice run in MPC, with a **"split" annotation**
  deciding the boundary. This is exactly sparq's convention #4 (no-proof-of-revealed-
  properties) and exactly the `Routing::{Disclosed, Hidden}` enum — but SMCQL's split is
  schema-annotation-driven and 2-party. The lesson sparq inherits: **the disclosed/hidden
  boundary is a first-class, declared annotation, not an optimiser side-effect.**
- **Conclave (EuroSys'19)** — N-party semi-honest *hybrid MPC+cleartext*; its planner inserts
  **STP (selective trusted party) / hybrid annotations** that trade a *quantified* leak for an
  order-of-magnitude speedup, and it pushes as much work as possible into cleartext at the
  edges. The lesson: leakage-for-speed is real and worth it, but **must be a DECLARED bounded
  leak** the data owners ratify — this is sparq's §2.1(3) leakage envelope.
- **Senate (USENIX'21)** — N-party *maliciously* secure; its planner **decomposes** the
  computation so sub-circuits run on **party-subsets in parallel**, and it is the standout
  evidence that malicious N-party relational analytics is tractable *because of* planning, not
  despite it. The lesson directly relevant to sparq's untrusted-planner stance: decomposition is
  the scaling lever. Security against malicious participants does not by itself cover
  an adversarial planner.
- **Secrecy (NSDI'23) / ORQ (SOSP'25)** — the oblivious-operator cost model and join-aggregate
  fusion. ORQ is the honest performance anchor for "even SOTA relational MPC is minutes-to-tens-
  of-minutes per query on LAN; joins are the cost center." The planner's job is to keep work OUT
  of MPC precisely because the secure path is this expensive.
- **Cerebro (USENIX'21)** — contributes *compute/release policies* + cryptographic auditing
  (accountability) — the model for sparq's **per-holder private-column policy** that gates what
  a plan is allowed to disclose (the C-B fail-closed check).
- **Federated-SPARQL planners (non-crypto): FedX, CostFed, ANAPSID, FedUP (WWW'24).** The
  source-selection + decomposition + join-ordering pipeline sparq's classic planner already
  implements. FedUP's *result-aware* plans (provenance over quotient summaries) are the lever to
  **minimise the source-combination blow-up before any MPC is invoked** — the single most
  valuable pre-MPC optimisation, because every extra source candidate multiplies the secure-join
  cost.

**Honest gap in the prior art:** all of the above are SQL/relational with a *trusted* query
compiler. None binds the split decision to (a) RDF global-IRI join keys as the crypto-free join
substrate, (b) per-source *issuer attestation* of the inputs, or (c) an explicitly **untrusted**
planner whose output the crypto layer re-validates. That triple is the sparq-specific design
work below — and it is integration of known parts, **not** a new cryptographic primitive.

---

## 4. Proposed design

### 4.1 A new opt-in glue crate: `sparq-fedplan-mpc`

The seam is its own concern (§2.2), so it gets its own opt-in member rather than coupling the
two existing crates (consistent with the project's opt-in-feature-architecture rule: core stays
lean; each new capability is its own crate/feature). It depends on `sparq-fedplan` (for
`select_sources` / `SourceDescriptor` / `plan_bgp`) and on `sparq-mpc` (for `Routing` /
`OperatorClass` / `OperatorRouting` / `FederatedQuery`), and produces the typed plan the
`sparq-mpc::pipeline` already consumes. Neither existing crate gains an MPC↔federation
dependency; both stay independently usable. The crate is **off by default** (a `fedplan-mpc`
cargo feature); nothing in the lean core path changes.

**Why not extend `sparq-fedplan`?** Its cost model is local and *trusted*; bolting an untrusted-
plan-validation and a privacy-policy gate onto it would muddy a clean planner. **Why not extend
`sparq-mpc`?** That crate is the protocol/primitive layer; a query optimiser does not belong in
it. The glue is a genuinely separate, smaller concern.

### 4.2 The privacy descriptor (the new input)

`sparq-fedplan::SourceDescriptor` describes a source's *content* (predicates, classes,
char-sets, authorities). The seam needs an orthogonal **privacy descriptor** per source:

- **Private predicate/column set** — which terms must NEVER leave the source in the clear (the
  flatmate salary). Default-deny is the safe posture: a term is disclosable only if the source
  explicitly marks it public (global-IRI facts are public by convention #6).
- **Attestation key id** — the issuer key the source's graph is signed under, collected into the
  disclosed key-set `K` (the `Flatmate::issuer_key` field already models this as an opaque id at
  the current tier; the attestation half stays gated on ZK-remediation #3 and the audits).
- **Willingness** — whether the source takes part at all (`participates`). This is a statement
  that the source is willing to publish. It is not an access-control decision (§9 Q4).

This descriptor is **the source's own declaration** — the planner reads it but the source
re-enforces it (C-B fail-closed), so a lying planner cannot override it.

### 4.3 The routing algorithm (proposed, three passes)

A planner pass over the SPARQL algebra producing `Vec<OperatorRouting>` + a leakage envelope:

1. **Source selection (reuse).** Run `sparq-fedplan::select_sources` to get per-pattern
   candidate sources, then prune by the privacy descriptor (a source that declares it won't
   participate drops out). FedUP-style result-aware pruning here is
   the highest-leverage pre-MPC win (§3) — fewer source combinations, less secure work.
2. **Disclosed/hidden partition (the core decision).** For each operator, apply convention #4
   greedily: **route `Disclosed` if every operand is a global IRI or a source-declared-public
   term** (verifier/holder recomputes in the clear — crypto-free); **route `Hidden(class)`
   otherwise**, tagging the `OperatorClass` so the pipeline reads off the per-operator security
   tier. The £100k threshold is the canonical `Hidden(Comparison)`; the membership join on the
   flat IRI is the canonical `Disclosed`. This is the decision `pipeline.rs` makes by hand
   today; the pass derives it from the descriptors.
3. **Leakage-envelope assembly + ratification.** Collect what every `Disclosed` route reveals
   (operands, cardinalities, source-attribution) into a declared envelope. Each holder
   **independently re-checks** that the proposed `Disclosed` routes for *its own* data are
   consistent with its private-column policy and **aborts (fail-closed)** otherwise; the
   verifier checks the envelope against its acceptance policy. Only a plan that survives both
   ratifications is executed.

The output is exactly the `FederatedQuery` + `Vec<OperatorRouting>` the pipeline consumes — so
this design *produces* the structure the pipeline today *receives by hand*, with no change to the
downstream MPC protocol.

### 4.4 How the two trust constraints are discharged

- **C-A (soundness under an untrusted plan).** Unchanged from the architecture's stance and the
  pipeline's existing mechanism: the disclosed-key join independently re-checks the join key, and
  the differential-vs-union-store anchor catches a wrong result. The proposed generalisation: the
  *eventual* collaborative proof (the gated, audit-pending step — `proof.rs` is honestly a
  `NotYetImplemented` stub) binds the result to the query over the graphs of **every holder on the
  roster**, so a run that left a source out has no valid proof. A proof relative to the *plan* would
  not do: it would accept a plan that dropped a source (§9 Q3).
  **Until that proof lands and is audited, the soundness claim is NOT met** — see §6. What exists is
  weaker (§8 Phases 5a and 5b): every holder and the verifier recompute the plan, and its digest is
  part of what the holders sign. That shows which plan they accepted, not that they followed it, so
  C-A stays *designed, not delivered*.
- **C-B (leakage under an untrusted plan).** Discharged by the §4.3-pass-3 dual ratification:
  the disclosure decision belongs to the data owners and the verifier, not the planner. A
  dishonest planner can at most propose an over-disclosing route, which a holder's fail-closed
  policy check rejects before any secret leaves the source.

### 4.5 Worked example (the four-flatmates query, end to end through the seam)

- **Sources:** four holders, each `SourceDescriptor` declaring `ex:memberOf` (public,
  global-IRI) and a privacy descriptor marking `ex:salary` private.
- **Pass 1 (selection):** all four answer the `?h ex:memberOf ex:flat` pattern; none is pruned
  (all participate).
- **Pass 2 (partition):** the membership join on `ex:flat` (a global IRI) → `Disclosed`; the
  cumulative-salary `> £100k` comparison (private operands) → `Hidden(Comparison)`.
- **Pass 3 (envelope + ratify):** the envelope declares "membership multiset disclosed; only the
  threshold verdict bit disclosed; exact cumulative salary never reconstructed." Each holder
  confirms `ex:salary` stays in the `Hidden` route (its policy holds → no abort); the verifier
  accepts the one-bit-output envelope.
- **Execution:** the produced `FederatedQuery` + routing feeds the existing
  `sparq-mpc::pipeline` driver unchanged — which is precisely the four-flatmates scenario that
  driver already runs. **The seam's job is to derive, rather than hand-write, that input.**

---

## 5. Options considered + honest trade-offs

| Option | Pros | Cons | Verdict |
|---|---|---|---|
| **(A) New `sparq-fedplan-mpc` glue crate** (recommended) | clean separation; neither existing crate gains a cross-dependency; opt-in; matches the precedent of standalone opt-in members | one more crate to maintain; the routing pass is genuinely new code | **Recommend** |
| (B) Extend `sparq-fedplan` with MPC-awareness | reuses the cost model in place | couples a trusted local planner to an untrusted-plan + privacy-policy concern it shouldn't own; bloats the federation planner; breaks the "fedclient is MPC-agnostic" design it already states | Reject |
| (C) Extend `sparq-mpc::pipeline` to do its own planning | keeps it one crate | puts a query optimiser inside the protocol/primitive crate; pulls `sparq-fedplan` into the crypto crate's dependency graph; conflates concerns | Reject |
| (D) Do nothing — keep hand-writing `FederatedQuery` per query | zero new code; fine for the single demo | does not scale past the four-flatmates demo; no source selection; no declared leakage envelope; the RQ2a decision stays implicit and un-auditable across queries | Reject for the general case; acceptable ONLY for the existing single demo |

**The honest trade-off on the disclosed/hidden greedy heuristic (§4.3 pass 2):** greedily
disclosing every global-IRI operand is the *cheapest* route and is correct for the driving use
case, but a more-private deployment may want to *hide* a global IRI too (e.g. to avoid leaking
*which* flat). The pass must therefore be **policy-parameterised**, not hard-coded to "disclose
all IRIs" — the privacy descriptor's default-deny posture (§4.2) supports a strict mode where
even a public-by-convention term is hidden if the source marks it so. This is a real cost-vs-
privacy knob, and the leakage envelope makes the chosen point explicit.

---

## 6. Honesty / what this design does NOT claim

This is a **proposal**, and the whole construction sits on top of an estate with explicit,
load-bearing caveats that this record does not weaken:

- **The collaborative ZK proof that would make the result sound-and-attested under an untrusted
  plan does NOT exist** — `sparq-mpc::proof` is an honest `NotYetImplemented` stub, and the
  pipeline today produces a `FederatedResponse` with **no proof**. So C-A's soundness argument
  (§4.4) is *designed*, not *delivered*: until the proof lands, the seam produces a correct
  disclosed result with a differential anchor, not a third-party-verifiable one.
- **The MPC layer is honest-majority, semi-honest only.** Nothing here promotes that; a
  malicious planner is tolerated for *soundness* only to the extent the (future, audited) proof
  and the existing differential re-check provide, and the malicious-security work is a separate
  in-flight line (the IT-MAC beads).
- **The ZK/MPC estate is NOT externally audited.** The external accredited-cryptographer audit
  (sq-qhy4, P0) is **pending**, and a fresh coZK soundness re-audit of any collaborative path
  (sq-9hrn) is required before any soundness/attestation claim. This record makes **no**
  unqualified privacy, soundness, or security claim, and the routing it designs does not change
  the estate's audit posture by one inch.
- **No performance numbers.** The §3 cost framing ("minutes-to-tens-of-minutes", "joins are the
  cost center") is the *published-literature* anchor (ORQ), cited as such — not a sparq
  measurement. No work-box timing appears here; sparq's own numbers for any of this do not exist
  yet and the work-box is non-canonical regardless.
- **B7 authorisation is out of scope** (§9 Q4). Z2 char-set source pruning: only what Phase 6
  lists has landed.

---

## 7. Recommendation

> **ACCEPTED** (issue #755 — see the decision log at the top). Option (A) is what shipped:
> `crates/sparq-fedplan-mpc`, opt-in behind the `fedplan-mpc` feature, OFF by default.

Adopt **Option (A)**: a new opt-in `sparq-fedplan-mpc` glue crate that turns the
hand-written `FederatedQuery`/`OperatorRouting` into the *output of an untrusted, policy-gated
routing pass* over `sparq-fedplan` source selection + a per-source privacy descriptor — with the
disclosed/hidden partition **ratified by the data owners and the verifier**, not imposed by the
planner. This is integration of known parts (relational-MPC split-execution + sparq's existing
federation planner + the existing MPC routing enum), not new cryptography. It is **decoupled**
from, and **does not gate**, the audit-pending crypto: the seam can be built and differentially
tested today; it simply does not *claim* soundness/attestation until the proof + audits land.

Sequencing intent: build the **descriptor + greedy-partition + envelope** core first (it is
useful immediately and unblocks the demo's generalisation), defer the **untrusted-plan
re-validation** (now split by §9 Q3 into a signed step and a proof step), and leave **B7
authorisation** to the holder side (§9 Q4).

---

## 8. Phased plan (each phase a future bead)

Ordered by leverage / dependency. Each is opt-in (`fedplan-mpc` feature), touches neither the
lean core nor the audit posture, and is differentially testable against the existing
four-flatmates pipeline.

> **Status as of 2026-12-24.**
> **LANDED:** Phases 1 (`sq-2q1x`), 2 (`sq-fix4`), 3 (`sq-i1wh2`), 4 (`sq-pwr.2`), 5a (`sq-1fo4`),
> 5b (#4853), 6 (`sq-pwr.3` + `sq-xkrt`), in `crates/sparq-fedplan-mpc/`.
> **NOT STARTED:** Phase 7 (holder-side access control). It is decided and can be built.
> **BLOCKED:** Phase 5c (proof), on a proof and on the audits `sq-qhy4` / `sq-9hrn`. Nothing in Phase 5 may be presented as sound before 5c. Per-phase annotations below.

1. **Phase 1 — `sparq-fedplan-mpc` crate skeleton + privacy descriptor.** **[LANDED — `sq-2q1x`]** Off-by-default opt-in
   crate depending on `sparq-fedplan` + `sparq-mpc`; define `SourcePrivacyDescriptor`
   (private-term set, attestation key id, reserved authorisation field) with default-deny
   semantics. Dependency-boundary proof (default build pulls neither into the other). *(P2)*
2. **Phase 2 — source-selection adapter.** **[LANDED — `sq-fix4`]** Wrap `sparq-fedplan::select_sources` to consume the
   privacy descriptor and prune sources that declare non-participation; surface the candidate set.
   *(P2, depends Phase 1)*
3. **Phase 3 — disclosed/hidden routing pass.** **[LANDED — `sq-i1wh2`]** The policy-parameterised greedy partition (§4.3
   pass 2) emitting `Vec<OperatorRouting>` + a `FederatedQuery`; default mode = disclose
   global-IRI operands, strict mode = honour per-source "hide even public" marks. Differential
   test: the produced routing reproduces the hand-written four-flatmates routing exactly. *(P2,
   depends Phase 2)*
4. **Phase 4 — leakage-envelope assembly + dual ratification.** **[LANDED — `sq-pwr.2`]** Compute the declared leakage
   envelope; each holder's fail-closed private-column re-check; verifier-side envelope acceptance
   policy. Negative tests: a plan that tries to disclose a private term is rejected by the
   holder; an over-leaking envelope is rejected by the verifier. *(P2, depends Phase 3)*
5. **Phase 5 — untrusted-plan re-validation.** Three steps. §9 Q3 gives the design.
   - **5a — canonical plan commitment.** **[LANDED — `sq-1fo4`,
     `crates/sparq-fedplan-mpc/src/binding.rs`]** `commit_plan` folds the per-pattern source
     assignment, the disclosed/hidden route, the predicates that each operator reads (those of
     hidden operators since 5b) and the participation set into a `PlanCommitment` whose
     `plan_digest()` is one `sparq_mpc::FieldWord`. It binds plan *content*, not enumeration order,
     and excludes `estimated_cardinality`. `revalidate_plan` compares it with a recomputed
     commitment and names the dropped source or re-routed operator. **This does not discharge
     C-A.** A planner that drops a source commits to the plan it ran. Only a party that recomputes
     the plan itself notices.
   - **5b — signed binding.** **[LANDED — #4853,
     `crates/sparq-fedplan-mpc/src/signed_plan.rs`]** The plan digest and the descriptor digest are
     in the run terms; holders and verifier recompute both with `accept_plan`. Tests
     (`tests/signed_plan.rs` there): a dropped source, a re-routed operator, a changed descriptor
     and a changed hidden operand are each refused before an input is shared; two holders given
     different plans refuse each other's commitments; a verifier with its own plan rejects a
     response made under another one; a plan that names a source outside the roster is refused; an
     unplanned signed run gives the same digests as before; a plan that does not describe the run is
     refused. *(P3, depends 5a)*
   - **5c — binding in the proof.** **[BLOCKED** on `proof.rs` ceasing to be a stub, on the
     external audit (`sq-qhy4`) and on the coZK re-audit (`sq-9hrn`)**]** The proof's statement is
     about the query and all committed graphs of the roster. `bind_plan_to_proof` returns
     `SeamError::Deferred` until then. *(P3, depends 5b)*
6. **Phase 6 — FedUP-style result-aware source-combination pruning.** **[LANDED — `sq-pwr.3`
   (Rule C1) + `sq-xkrt` (Rule C2, the quotient-summary rule); the value-overlap prune remains
   deliberately DECLINED as not recall-safely expressible from the public summary — see the
   crate README]** Add provenance/quotient-
   summary pruning to Phase 2 to cut the source-combination blow-up before MPC (the highest-
   leverage pre-MPC cost win). **Rule C1** (`sq-pwr.3`) collapses the whole combination space
   when any conjunct has no candidate source (`∅ ⋈ R = ∅`) — sound, but it only fires on an
   already-dead query. **Rule C2** (`sq-xkrt`) is the rule that fires on the **live** path, and
   is the actual FedUP *provenance-over-quotient-summaries* lever: a source's served
   characteristic sets (`scs:`) partition its subjects by their **exact** predicate set, so if
   two patterns share a **subject**-position join variable and no characteristic set of a source
   carries both their predicates, no subject of that source satisfies both conjuncts — that
   same-source pairing, and every source-combination containing it, is provably dead, while the
   source stays a valid candidate for each pattern *individually*. Recall-safety rests on the
   trusted builder-only `SourceDescriptor::char_sets_complete()` declaration, or the unchanged
   accounting guard (`Σ_{C ∋ p} subjects == void:distinctSubjects` over distinct set keys).
   Without the declaration, a truncated / unknown / non-partition summary **declines**;
   falsely declaring completeness can drop answers (lose recall), like authority completeness.
   `route_live_combinations` enumerates the combinations that survive and feeds only those to the
   Phase-3 routing. `LiveRouting::holders_to_ask` then names the holders that a surviving
   combination needs for each pattern, and `sparq_mpc::run_federated_by_pattern` asks only those.
   **What this saves:** the evaluation and the disclosure of rows that no answer can use. **What it
   does not save:** any MPC work. The joins of that pipeline are in the clear, and its secure sum
   and comparison take one input from every holder, whatever the combinations are. The pipeline
   does not go through the combinations one by one: a single join over the rows of all asked
   holders gives the same answers, and reads each row once instead of once per combination. The
   saving that §3 hopes for needs an executor that joins hidden keys, where each pair of sources
   costs secure comparisons.
   *(P3, depends Phase 2)*
7. **Phase 7 — holder-side access control (was: B7 source skipping).** **[NOT STARTED]** An
   adapter that lets an MPC holder evaluate over the authorised view of a `sparq-solid` store for
   an authenticated requester (§9 Q4). It lives outside `sparq-fedplan-mpc`. Tests: the plan, the
   roster and the message sizes are the same for a holder that authorises everything and one that
   authorises nothing; the result equals the plain query over the union of authorised views; an
   unauthenticated requester sees an empty view. *(P3)*

---

## 9. Questions and decisions

*Q1 and Q2 were settled with [#755](https://github.com/sparq-org/sparq/issues/755), Q3 and Q4 with
[#4853](https://github.com/sparq-org/sparq/issues/4853). Q3 is implemented except for its proof step
(§8 Phase 5c). Q4 is a decision about design, and no code implements it yet.*

1. ~~**Crate vs feature granularity.**~~ **RESOLVED (#755): the STANDALONE CRATE.**
   `sparq-fedplan-mpc` is its own `publish = false` workspace member, additionally gated behind
   an `fedplan-mpc` feature that is OFF by default, so the default build compiles an empty crate
   and `sparq-fedplan` / `sparq-mpc` stay decoupled from each other. The original question — a
   standalone member vs an `mpc` feature *inside* `sparq-fedplan` — was answered as §5/§7
   recommended, the coupling cost being the deciding factor.
2. ~~**Default disclosure posture.**~~ **RESOLVED (#755): DEFAULT-DENY**, in two layers, because
   the question as posed (disclose-all-global-IRIs *vs* default-deny) turned out not to be a
   single knob. **Predicates are default-deny with no exception** — private unless the holding
   source explicitly marks them public, and an operator discloses only if *every* operand is
   disclosable for *every* contributing source. **Global IRIs keep the convention-#6 shortcut in
   the default policy** (`RoutingPolicy::Default`, the cheap demo-matching route) and lose it
   under `RoutingPolicy::Strict`, the §5 "hide even a public term" knob. Either way the leakage
   envelope declares the result and Phase 4's dual ratification lets a holder veto it.
3. ~~**Where does the untrusted-plan re-validation bind?**~~ **DECIDED: in the run terms** (§9.1).
4. ~~**B7 scope.**~~ **DECIDED: out of scope; the holder applies its own policy** (§9.2).

### 9.1 Q3 — where the plan binds

**Terms.** The *roster* is the verifier's list of holders and their public keys. The *run terms*
(`RunTerms`, `sparq-mpc/src/signed_outcome.rs`) are the challenge, the query digest and the roster.
Every input commitment and every signature covers their digest.

**What a signed run gives without a plan.** `run_federated_signed` signs the query text, the threshold, the
join variable, the key-set, the results and one input commitment per holder. A verifier with its own
roster notices a missing holder (`BindingError::MissingHolder`). The routing, the assignment of
patterns to sources and the descriptors are not signed (`verify_signed_response` says so for the
routing). The signatures are evidence for an audit, not a proof.

**Alternatives.**

| | Where the plan digest goes | Assessment |
|---|---|---|
| A | A new word in `FederatedStatement` (what `bind_plan_to_proof` proposes) | Changes a layout that is pinned on purpose, and has no effect until a proof exists. |
| B | A new field of `RunTerms` | Works today, but changes the format of all run terms. Gains nothing over C. |
| **C** | **A public parameter of `query_digest`** | **Chosen.** The function already takes such parameters. The query word is in the run terms and in `FederatedStatement`, so signatures cover the plan now and a proof would later, with no change to either format. |
| D | Nowhere. A proof about query, roster and committed graphs does not need the plan. | Right for soundness, and adopted for 5c. Not enough alone: the plan decides what is *disclosed*, and an audit must see which plan the holders accepted. |

**What is bound.** Two words, each with its own domain tag, added after the existing parameters:

- the **plan digest**, `PlanCommitment::plan_digest()`;
- a **descriptor digest** over the source and privacy descriptors that the plan was computed from,
  and the routing policy. Without it two parties can recompute different plans and not know why.

The query text is already in the query digest. The plan digest refers to patterns only by number,
so neither word is meaningful without the other.

**Who checks, and against what.**

1. *Each holder, before it commits to an input.* It computes the plan from the query text, the
   published descriptors and the policy. It requires `revalidate_plan` to return `Bound` against the
   planner's claim and applies its own disclosure policy (`ratify_envelope`). It checks that there
   is one descriptor for each holder on the roster and none for anyone else, and that the plan
   reads the private input of each of them. It builds the run terms from **its own** digests.
2. *Holders against each other.* If the planner gave them different plans, their terms differ, and
   `accept_commitments` refuses the other commitments (`BadSignature`). This happens before
   anything is shared.
3. *The verifier.* It recomputes the plan from its own query, descriptors and roster, builds the
   terms, and verifies. It never takes a digest from the planner or the response.

A holder that may not see the others' descriptors can check only its own part. The verifier's check
then carries the rest.

**What this does and does not give.** With 5b, a planner cannot make honest parties accept
different plans, or a plan that differs from the one they recompute. The signatures show that the holders
*accepted* the plan, not that they *followed* it. A source with a false descriptor, or one that omits
rows, is not detected. Leaving out a source that the descriptors make a candidate is.

**What 5c must prove.** The result is the answer to the query over the graphs committed by *every*
holder on the roster. A source that the plan skips must be shown to contribute nothing, or take
part. "The result follows from plan P" is too weak, because P may have dropped a source. The plan
words stay in the statement for the disclosure check.

**How 5b is built.** `signed_outcome.rs` and `federated_binding.rs` have no code change.

- `sparq-mpc/src/pipeline.rs`: `FederatedQuery` has a field `public_parameters`. `signed_run_terms`,
  `run_federated_signed`, `verify_signed_response` and `audit_signed_response` all read the query,
  so none of them can leave the parameters out and no signature changed. Without parameters the
  digests stay the same.
- `sparq-fedplan-mpc/src/signed_plan.rs`: `plan_query` computes the plan, and `accept_plan` makes the
  checks above and returns the two words. The descriptors must match the roster one to one. A
  holder also passes its *own* two descriptors, which must say the same as the published ones.
  Otherwise a planner that shows everybody the same changed descriptor could keep that holder out.
- *Descriptor encoding.* Sorted by source, with every list preceded by its length. The floating-point
  numbers are average multiplicities, encoded as the bits of the `f64`. NaN and infinities are
  refused, and `-0.0` counts as `0.0`. Left out are the authorities, which follow from the other
  fields, and an explicit mark `Private`, which means the same as no mark.
- *Hidden operands.* `commit_plan` takes the operators and covers the predicates of hidden ones, under
  version 2 of the domain tag. The leakage envelope does not declare these. So the commitment and its
  digest are for parties that have the query, not for publication: the digest has no random part, and
  an outsider could test guesses against it.
- *The run.* The pipeline takes no plan and routes its operators in a fixed way,
  `sparq_mpc::federated_routing`. The parties pass it as `PlanInputs::run_routing`, and a plan that
  routes an operator differently is refused. The pipeline sums one fixed predicate,
  `sparq_mpc::FEDERATED_PRIVATE_INPUT`, over all holders on the roster. A plan is refused if a hidden
  operator reads something else, or if a holder on the roster is no candidate for that predicate.
- *Limits.* The patterns and operators are derived from the query text by
  the caller, and nothing compares them with it.
- The combinations that `route_live_combinations` selects are not in the commitment, which names every
  candidate of a pattern. `run_federated_by_pattern` uses them, so it has no signed variant. For one,
  the narrowed selection has to be committed, or recomputed by every party.
- `bind_plan_to_proof` stays deferred. In 5c it compares the recomputed query word with the
  statement's `query_digest`, instead of adding a word.

### 9.2 Q4 — access-control-aware source skipping

**The question.** SAFE (Khan et al., *J. Biomedical Semantics* 8:5, 2017) skips sources that the user
may not read, before the query is sent. Solid has two policy languages for this, WAC and ACP, and
`sparq-solid` evaluates both. Should the planner here do the same?

**Why it is not harmless.** An authorisation decision is itself information. "Holder B refuses this
requester" can show that B has a record about someone and restricts it. A skipped source is visible
in the participation set of the plan, in the list of pruned sources and their reasons, and in the
roster. The planner is untrusted (C-B), so it is the wrong party to learn it.

**Alternatives.**

| | Who evaluates the policy | Who learns the decision | Assessment |
|---|---|---|---|
| A | The planner, as in SAFE | Planner, and everyone who sees the plan. The policies too, which can name people and groups. | Rejected. |
| B | The holder, which publishes yes or no | Everyone who sees the plan | Allowed only as the holder's deliberate choice (`participates = Some(false)`). Never derived automatically from a policy. Saves work. |
| **C** | **The holder, which takes part in any case** | **Only the holder, except for what the result shows** | **Chosen.** Costs the work that skipping would save. |
| D | The parties, under MPC | Nobody | Not needed. A holder knows its own policy, so there is no private input to combine. |

**Decision.** Access control is out of scope for `sparq-fedplan-mpc`. The seam never reads a policy
and gets no dependency on `sparq-solid`. The policy is evaluated on the holder's machine, against a
requester that authenticated *to the holder*, not one that the planner names. `sparq-solid` already
has the needed form: `PodStore::view_for` gives a view in which a forbidden graph looks the same as an
absent one, and an unknown session sees nothing. The holder then evaluates its part of the query over
that view. A holder that authorises nothing contributes an empty or neutral input.

**What still leaks.**

- The result. An empty join can tell the requester that some holder contributed nothing.
- Row counts, wherever an operator discloses them. They must be padded or accepted in the leakage
  envelope.
- Descriptors that a holder tailors to one requester. Published descriptors must be the same for
  every requester.

**What it needs** (Phase 7, not started). `sparq-mpc`'s `Holder` owns a whole graph and has no notion
of a view, so an adapter is needed. A holder without a private row makes `share_private_input` return
an error today, and gives `share_private_inputs` a shorter input. Either would show the refusal. Each
operator needs a rule for a neutral input of fixed size. A response must always state that it covers
only data that each holder authorises, whether or not anything was withheld.
