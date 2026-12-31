<!-- sq-2q1x / sq-fix4 / sq-i1wh2 / sq-pwr.2 / sq-pwr.3 / sq-xkrt; sq-1fo4: internal README for a publish=false crate; full design lives in research/mpc-untrusted-planner-routing-design.md. -->
# sparq-fedplan-mpc

The opt-in seam between cost-based federated source selection (`sparq-fedplan`) and MPC-over-federated-SPARQL routing (`sparq-mpc`) — without coupling the
two upstreams to each other. Behind the **`fedplan-mpc` cargo feature, OFF by default**; the default build compiles an empty crate and pulls in neither
upstream. Per-item statements, recall-safety arguments and error cases live in the module rustdoc; the design record is
[`research/mpc-untrusted-planner-routing-design.md`](../../research/mpc-untrusted-planner-routing-design.md).

## 🚀 Quickstart

Internal crate (`publish = false`); enable the feature in the workspace, select the participating sources (Phase 2), result-aware-prune the source
combinations (Phase 6), partition the operators disclosed-vs-hidden (Phase 3), assemble + dual-ratify the declared leakage envelope (Phase 4). For a signed
run, compute the plan with `plan_query` instead and have every party check it (Phase 5; full example in the `signed_plan` rustdoc):

```rust
// behind `--features fedplan-mpc`
let selected = sparq_fedplan_mpc::select_private_sources(&bgp, &descriptors, &privacy)?;
// Phases 6 and 3 — skip the source combinations proved dead, route the operators for the rest
let plan = sparq_fedplan_mpc::route_live_combinations(
    &bgp, &descriptors, &selected, &privacy, &operators, RoutingPolicy::Default, max_combinations,
)?;
let Some(routing) = plan.routing else {
    return Ok(no_solutions); // no combination is live, so nothing runs (an aggregate still gives its value over no rows, e.g. COUNT = 0)
};
// the holders to ask for each pattern; an error if the plan hides what the pipeline would join in the clear
let asked = plan.holders_to_ask(&bgp, &operators)?; // for sparq_mpc::run_federated_by_pattern, once ratified
let selected = plan.selected; // only the candidates that a live combination uses
// routing.routing — Vec<OperatorRouting> the sparq-mpc pipeline consumes
let envelope = sparq_fedplan_mpc::assemble_leakage_envelope(&routing, &operators, &selected)?;
// dual ratification: each holder fail-closed + the verifier's budget; `holders` = one descriptor per participating source, no others
match sparq_fedplan_mpc::ratify_envelope(&envelope, &holders, Some(budget)) {
    RatificationOutcome::Ratified => { /* cleared for execution */ }
    rejected => { /* a holder policy missing or extra, a holder vetoed a private-term disclosure, or the verifier rejected an over-leak */ }
}
// Phase 5 — a signed run. `inputs`: PlanInputs with the BGP, operators, `sparq_mpc::federated_routing(threshold)` and `FEDERATED_PRIVATE_INPUT`, descriptors, policy and roster, from each party's OWN values.
let claimed = sparq_fedplan_mpc::plan_query(&inputs)?.commitment; // the planner, not trusted
// each holder, before it commits to an input: recomputes the plan and refuses any other
let accepted = sparq_fedplan_mpc::accept_plan(&inputs, &claimed, PlanParty::Holder { source, privacy })?;
// the verifier does the same with PlanParty::Verifier { max_disclosed_operands }
let parameters = accepted.as_parameters(); // plan digest and descriptor digest
let query = sparq_mpc::FederatedQuery { public_parameters: &parameters, ..query }; // now every signature covers them
```

## ✨ Features

- **`SourcePrivacyDescriptor`** (Phase 1, sq-2q1x) — the per-source privacy declaration. Posture is **default-deny**: a predicate is disclosable only when
  the source explicitly marks it `Public`; ratification re-checks it fail-closed against the declared envelope.
- **`select_private_sources`** (Phase 2, sq-fix4) — the **source-selection adapter**: runs `sparq-fedplan::select_sources` over the BGP + descriptors, then
  **prunes** any source whose descriptor declares it will not participate (`participates == Some(false)`), surfacing the retained per-pattern candidates
  plus an **audit trail** (`pruned`) of what was dropped and why. Participation/authorisation is the **only** prune rule — a source holding a *private*
  predicate stays a candidate (its in-clear-vs-MPC routing is the Phase-3 decision), so the adapter is recall-safe and loses no answers.
- **`route_operators`** (Phase 3, sq-i1wh2) — the **disclosed/hidden routing pass**: given the Phase-2 selection, the privacy descriptors and the query's
  `QueryOperator`s, it classifies each operator `Disclosed` (every operand disclosable in the clear) or `Hidden(class)` (default-deny otherwise — routes
  through the MPC path), emitting the `Vec<OperatorRouting>` the `sparq-mpc` pipeline today receives hand-written. The `RoutingPolicy` knob picks the cheap
  default (disclose global-IRI operands) or the strict "hide even a public term" route, where a global IRI needs every contributing source to mark its predicate public and an empty contributing set is never consent; the most-private contributing source wins per operand. Every participating source in the Phase-2 selection must have exactly one descriptor: a missing one is refused (`SeamError::DescriptorMismatch`) before any operator is classified; descriptors for non-participants are ignored.
- **`assemble_leakage_envelope` + `ratify_envelope`** (Phase 4, sq-pwr.2) — the **leakage-envelope assembly + dual-ratification** gate.
  `assemble_leakage_envelope` derives a declared `LeakageEnvelope` that **honestly enumerates** what the plan reveals — the operator structure
  (count/class/label), the disclose/hide partition, the operands each `Disclosed` operator exposes, and which sources participate — **over-counting, never
  under-counting**. `ratify_envelope` then runs the dual gate: each **holder** fail-closed-rejects an envelope declaring a disclosure of one of its own private predicates
  (constraint C-B — the most-private holder wins), AND the **verifier** rejects an over-leaking envelope (distinct disclosed operands exceeding its
  budget), returning a `RatificationOutcome` naming *which* ratification failed and *why*. The holder policies must cover the envelope's participation set exactly: a missing participant policy (including an empty list), a policy for a non-participant, or a disclosure with no participant at all is `ParticipationMismatch`. Ratification attests only the declared operand list (see the threat-model note below). There is no holder-check exemption: a disclosed anonymous global IRI is recorded as `ANONYMOUS_GLOBAL_IRI`, which each holder must mark public to consent to. These are plan-time policy checks over the supplied descriptors, not cryptographic enforcement.
- **`prune_source_combinations`** (Phase 6, sq-pwr.3 + sq-xkrt) — the FedUP-style **result-aware source-combination prune** over the Phase-2 selection. The
  seam's secure-join cost grows with the number of source *combinations* (one source per pattern) it considers, so this pass surfaces the combinations that
  **provably contribute no answer** and the seam routes fewer toward MPC. Two recall-safe rules:
  - **Rule C1 — unsatisfiable-conjunct collapse.** An empty Phase-2 candidate list proves that conjunct empty, so the conjunction is unsatisfiable and
    **every** combination is dead (`∅ ⋈ R = ∅`).
  - **Rule C2 — dead same-source star pairing** (the FedUP *quotient-summary/provenance* rule, and the one that fires on the **live** path). If two
    patterns share a **subject**-position join variable and **no** served characteristic set of a source carries both their predicates, assigning *both*
    patterns to that source is dead, along with every combination containing that pairing — while the source stays a valid candidate for each pattern
    **individually** (a cross-source combination is untouched). It trusts the builder-only `SourceDescriptor::char_sets_complete()` opt-in, otherwise requiring `Σ_{C ∋ p} subjects == void:distinctSubjects`
    over DISTINCT set keys. Absent the flag, truncated, repeated-key or unknown summaries decline unchanged; falsely declaring completeness can drop answers (lose recall).

  The Phase-2 selection passes through **unchanged** (advisory + auditable), reporting `bgp_satisfiable`, the empty-pattern witnesses, the Rule-C2
  `dead_pairings` + `dead_patterns`, the BGP join components, and a combination-dead audit trail; `combination_is_dead(&assignment)` is the per-combination
  test an enumerator runs, returning `false` ("keep it") for anything it cannot prove. The value-overlap / bound-IRI-propagation prune is **deliberately
  declined** — not recall-safely expressible from the public summary (single-IRI `may_hold_authority`, no authority-set enumerator) — so a future
  contributor does not build an unsound prune. Pattern ids that are not a permutation of the BGP's, an out-of-range candidate index, and a `source_id`
  mismatched to its descriptor all fail closed (`DescriptorMismatch`/`SourceCombination`).
- **`route_live_combinations`** (Phase 6 into Phase 3) — acts on that report: it enumerates the combinations not proved dead (up to a limit, else `SeamError::TooManyCombinations`), narrows the selection to the candidates they use, and runs `route_operators` on it. No source leaves the plan while a combination is live, so the same policies decide the routing. `LiveRouting::holders_to_ask` gives the holders for each pattern to `sparq_mpc::run_federated_by_pattern`, which asks nobody else. It refuses a pattern whose predicate the plan does not disclose (`SeamError::PatternNotDisclosed`). A holder that is not asked evaluates less and discloses fewer rows, and the answers stay those of the full plan. **No MPC cost is saved**: that pipeline joins in the clear, once per pattern, and its secure sum covers every holder. The `live` list itself is for an executor that joins one combination at a time under MPC, and there is none. Pass only patterns that every answer must match (no `OPTIONAL` patterns), and only operators that read those patterns: one that names another predicate is refused (`SeamError::OperandOutsideBgp`), because the policy of a source outside this selection would not count (a `GlobalIri` operand without a predicate cannot be checked). Route such an operator with `route_operators` over a selection for all its patterns.
- **`commit_plan` + `revalidate_plan`** (Phase 5a, sq-1fo4) — `commit_plan` reduces the plan (per-pattern source assignment, disclosed/hidden route, the
  predicates each operator reads, participation set) to a deterministic, domain-separated `PlanCommitment` whose `plan_digest()` is one
  `sparq_mpc::FieldWord`. It binds plan **content**, not enumeration order, and excludes `estimated_cardinality` (a cost estimate). Operators, routing,
  envelope and selection that disagree are refused (`DescriptorMismatch`/`PlanBinding`). `revalidate_plan` compares a *claimed* commitment with a
  *recomputed* one and names the **dropped source** / **re-routed operator** via `PlanDivergence`; a digest mismatch is never `Bound`.
- **`plan_query` + `accept_plan`** (Phase 5b, #4853) — the **signed binding**. Every holder, before it commits to an input, and the verifier recompute the plan
  from their own values. `accept_plan` refuses another plan, descriptors that do not match the roster one to one, a changed own descriptor, a plan that
  does not describe the run (another route or operand, or a holder on the roster without a private input), and a plan that a disclosure policy forbids. It returns the public parameters for the run terms of `sparq-mpc`: the plan digest and a digest of the descriptors and policy.
  Parties with different plans then refuse each other's signatures, holders before anything is shared. **Evidence for an audit, not a proof**: holders *accepted*
  the plan, which does not show that they *followed* it, and a false descriptor that its holder stands by is not detected.
- **`bind_plan_to_proof`** (Phase 5c) is **DEFERRED**: it returns `SeamError::Deferred` naming its gates, because no collaborative proof exists
  (`sparq-mpc::proof` is an honest `NotYetImplemented` stub) and `sq-qhy4` + `sq-9hrn` are pending. Design record **§9.1** says what it must prove.

> **Internal crate — not published** (`publish = false`). **No soundness or privacy claim.** Phases 2–6 are **plumbing — source-selection + result-aware combination pruning + disclosed/hidden routing +
> leakage-accounting/ratification + a canonical plan encoding, not a cryptographic guarantee**: they perform **no** MPC, run **no** privacy-bearing cryptographic logic, open nothing, and verify nothing
> cryptographic — the descriptors and operators are the caller's own inputs, the combination prune reads only the already-public Phase-2 selection, the envelope is a *declaration* of what the plan
> reveals, the dual ratification is a *plan-time policy gate* (not a runtime guarantee a malicious holder/verifier honours it), and the Phase-5 plan commitment is a domain-separated *digest of plan
> metadata* which **provides no soundness on its own**. The MPC estate (`sparq-mpc`) is **research-grade, honest-majority semi-honest only, and NOT externally audited** —
> the cryptographer sign-off (`sq-qhy4`) and coZK re-audit (`sq-9hrn`) are pending. The further privacy-bearing work (Phase 5's proof step `bind_plan_to_proof`, authenticated-input attestation) is
> **deferred and audit-gated**; nothing here is a working protocol.
> <!-- privacy-claims-allow: NEGATIVE/scoped — denies any privacy/soundness property; audits sq-qhy4 / sq-9hrn pending -->

**Threat-model / leakage note (honest).** Phase 2 reads each source's *own* declared `SourcePrivacyDescriptor` to decide participation; Phase 6 reads only the (public) Phase-2 selection to decide
which combinations are infeasible (revealing nothing beyond what the caller's own descriptors already imply, and making **no** value-overlap inference); Phase 3 reads `may_disclose` per operand to
decide the route. Per constraint C-B (§2.2) the descriptor is the source's declaration — Phase 4's `ratify_envelope` has each holder **re-enforce** it fail-closed and the verifier ratify the leakage
envelope, so an envelope that **declares** an over-disclosure is **rejected, not honoured**. Ratification attests only the declared operand list: build the envelope with `assemble_leakage_envelope` from the operators that run, keep it in step through execution, and rebuild and re-ratify after any change; a planner that also writes the envelope can mislabel a disclosure undetected. The plan **itself reveals** the **operator structure** (count, class, order), the **disclose/hide partition**, the
**disclosed operands** and the **participating sources** — enumerated honestly (over-counting) in the envelope — but **not** hidden-operand values or result cardinalities; nothing here claims what is
learned once a query executes, because no query executes here. Phase 5's `PlanCommitment` carries **plan metadata only**: source ids, operator labels and classes, and the predicate ids that operators
read — no operand values, result rows or cardinalities. It names the predicates of *hidden* operators, which the envelope does not. **Give it and its digest only to parties that may see the query**: the digest is not
randomised, so an outsider could test guesses against it.

## 📚 Learn more

- Design: [`research/mpc-untrusted-planner-routing-design.md`](../../research/mpc-untrusted-planner-routing-design.md).
- Contributing: [`AGENTS.md`](../../AGENTS.md).

## License

[MIT](../../LICENSE).
