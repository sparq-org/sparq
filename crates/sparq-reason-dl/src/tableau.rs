//! L3 (part 2) — the terminating ALCH tableau: consistency + class satisfiability.
//!
//! 🤖 SPARQ agent. Bead sq-pbz04.4.3 (epic sq-pbz04.4, design record
//! `research/owl2-direct-semantics-scoping.md` §3). A completion-forest tableau with GCI
//! internalisation, completion rules matched modulo the role
//! hierarchy, ancestor **subset blocking**, and dependency-directed backjumping over
//! `⊔`-branches. The termination / soundness / completeness argument is reproduced in
//! full below (§3–§5), following Baader & Sattler, *An Overview of Tableau Algorithms
//! for Description Logics*, Studia Logica 69(1):5–40, 2001.
//!
//! # 1. Fragment (exactly ALCH — nothing more)
//!
//! - **Concepts:** named classes, `owl:Thing` (⊤), `owl:Nothing` (⊥), `⊓`, `⊔`, `¬`,
//!   `∃R.C`, `∀R.C` over **named** object properties only.
//! - **TBox:** arbitrary GCIs `C ⊑ D`; `owl:equivalentClass` as two GCIs;
//!   `owl:disjointWith` as `C ⊓ D ⊑ ⊥`; `rdfs:domain` as `∃R.⊤ ⊑ C`; `rdfs:range` as
//!   `⊤ ⊑ ∀R.C`.
//! - **RBox:** `rdfs:subPropertyOf` hierarchies over named object properties; `⊑*` is
//!   the reflexive-transitive closure of the asserted inclusions.
//! - **ABox:** ground class assertions `C(a)` and role assertions `R(a, b)`.
//! - **NOT in the fragment** (and structurally unrepresentable in [`crate::model`]):
//!   inverse roles, transitivity (opt-in-recoverable: §5a, the `dl_transitive` feature)
//!   and all other role characteristics, cardinality /
//!   functionality, nominals (`oneOf`/`hasValue`), datatypes and data properties,
//!   `owl:sameAs` / `owl:differentFrom`, property chains, keys. The L1 extractor
//!   ([`crate::extract()`]) fail-closes on all of them, so
//!   [`consistency_from_extraction`] returns [`UnknownReason::OutOfFragment`] **before
//!   the tableau starts** — an out-of-fragment input never receives a verdict.
//!
//! # 2. The procedure
//!
//! **Preprocessing.** Every TBox axiom is desugared to GCIs as above and each GCI
//! `Cᵢ ⊑ Dᵢ` is **internalised** into the universal constraint
//! `Uᵢ = nnf(¬Cᵢ) ⊔ nnf(Dᵢ)` (negation normal form via [`crate::nnf`]; NNF is an
//! equivalence-preserving rewrite). ABox class assertions are NNF'd and seeded into the
//! labels of their individuals' **root nodes**; ABox role assertions become edges
//! between roots. When there is no ABox individual, a single fresh unconstrained root is
//! created: the OWL 2 Direct Semantics interprets over **non-empty** domains, so
//! TBox-only inconsistencies such as `⊤ ⊑ ⊥` are still caught. For class
//! satisfiability of `C` an extra fresh root labelled `{nnf(C)}` is added (`C` is
//! satisfiable w.r.t. `O` iff `O ∪ {C(a_fresh)}` is consistent, `a_fresh` occurring
//! nowhere else). Every concept that can ever appear in a label is interned into a
//! fixed table up front; expansion manipulates only table indices and **cannot mint a
//! new concept** (debug-asserted against `nnf::subexpression_closure`).
//!
//! **Completion rules** (on the current label `L(x)`; `S ⊑* R` written for the role
//! closure):
//!
//! - **GCI-rule:** if `Uᵢ ∉ L(x)` for some internalised constraint: add `Uᵢ` to `L(x)`.
//! - **⊓-rule:** if `(C₁ ⊓ … ⊓ Cₙ) ∈ L(x)` and some `Cᵢ ∉ L(x)`: add every `Cᵢ`.
//! - **∀-rule:** if `∀R.C ∈ L(x)`, there is an edge `x –S→ y` with `S ⊑* R`, and
//!   `C ∉ L(y)`: add `C` to `L(y)`.
//! - **⊔-rule:** if `(C₁ ⊔ … ⊔ Cₙ) ∈ L(x)` and no `Cᵢ ∈ L(x)`: **choose** some `Cᵢ`
//!   and add it. Try disjuncts left to right, backjumping on clashes (§4).
//! - **∃-rule:** if `∃R.C ∈ L(x)`, `x` is **not blocked** (below), and there is no edge
//!   `x –S→ y` with `S ⊑* R` and `C ∈ L(y)`: create a fresh tree successor `y` of `x`
//!   with edge label `R` and `L(y) = {C}`.
//!
//! A **clash** is `⊥ ∈ L(x)` (including an empty structural union) or
//! `{A, ¬A} ⊆ L(x)` for a named class `A`. A clash anywhere abandons the branch.
//! A clash independent of all live choices yields `Unsatisfiable`. A clash-free
//! branch with no applicable rule is **quiescent** and yields `Satisfiable`.
//!
//! **Blocking (ancestor subset blocking).** A node `y` is *blocked* iff some non-root
//! node `v` on the tree path from `y`'s root down to `y` (including `y` itself) has an
//! ancestor `x` in that path with `L(v) ⊆ L(x)`. This explicit form is equivalent to
//! the standard recursive definition — "`v` is *directly blocked* iff no strict
//! ancestor of `v` is directly blocked and `L(v) ⊆ L(x)` for some ancestor `x`; `y` is
//! blocked iff `y` or a strict ancestor of `y` is directly blocked" — because the
//! *topmost* `v` with the subset property is exactly the directly blocked one. Roots
//! (ABox individuals, the fresh roots) are never blocked, but a root **may serve as a
//! blocker**: soundness of that is argued in §5 (it needs no inverse roles). Blocking
//! gates **only** the ∃-rule and is re-evaluated on the *current* labels at every
//! prospective application — never cached. All other rules keep firing on and into
//! blocked nodes; in particular the ∀-rule keeps propagating into a blocked node, so
//! the subset test is never made against a stale label (labels grow monotonically: a
//! blocked node can become unblocked when its label outgrows its blocker's, and the
//! implementation must — and does — notice).
//!
//! # 3. Termination (following Baader & Sattler 2001, the ALC-with-GCIs configuration;
//! role hierarchies change nothing because blocking is label-based only)
//!
//! 1. **Finite closure.** Let `sub(O)` be the subexpression closure
//!    ([`crate::nnf::subexpression_closure`]) of the preprocessed input: all `Uᵢ`, the
//!    NNF of every ABox-asserted concept, and (for class satisfiability) `nnf(C)`.
//!    `sub(O)` is finite and linear in the input size (NNF does not duplicate
//!    subterms). Every label is always a subset of `sub(O)`: the seeds are members, and
//!    each rule adds only ⊓/⊔-members or ∃/∀-fillers of concepts already in some label
//!    (all subexpressions), or a `Uᵢ` (a seed). The implementation enforces this
//!    structurally — the closure is interned before expansion and the rules move only
//!    indices. Blocking ignores dependencies. Hence at most `2^|sub(O)|` distinct labels exist.
//! 2. **Monotone rules.** Within one branch, rules only add concepts to labels or add
//!    nodes and edges; nothing is ever removed (backtracking abandons a branch and
//!    resumes from a snapshot of an earlier choice point — it never shrinks a label
//!    within a branch). Each rule instance's applicability is extinguished by the very
//!    addition it makes, so on a fixed node set only finitely many applications occur.
//! 3. **Depth bound — where blocking is load-bearing.** Only the ∃-rule lengthens a
//!    tree path, and it is gated on the focus node being unblocked. Suppose it is about
//!    to fire on a node `y` whose tree path from its root contains more than
//!    `2^|sub(O)|` non-root nodes. By (1) and pigeonhole, two nodes on that path carry
//!    *equal* labels at this instant; the lower one, `v`, then satisfies `L(v) ⊆ L(x)`
//!    for its ancestor `x` — so `y` is blocked by the §2 definition (`v` lies on `y`'s
//!    path), and the rule does not fire: contradiction. Subset blocking can only fire
//!    *earlier* than this equality bound. Every tree path therefore stays at most
//!    `2^|sub(O)| + 1` nodes deep.
//! 4. **Node bound.** A node gains tree successors only via the ∃-rule, at most once
//!    per `∃R.C ∈ sub(O)`: after firing, the fresh `R`-successor containing `C`
//!    falsifies the rule's precondition forever (labels and edges only grow). So
//!    out-degree is bounded by `|sub(O)|` plus, at roots, the asserted ABox edges.
//!    Finitely many roots + bounded depth (3) + bounded out-degree ⇒ each branch's
//!    forest is finite; with (2), each branch performs finitely many rule applications.
//!    The ⊔-search tree is finitely branching (disjunction width) with depth bounded by
//!    the per-branch application count. Each retry restores a snapshot with strictly
//!    fewer alternatives remaining. Backjumping only skips subtrees. The procedure
//!    terminates on **every** input independently of the work budgets. ∎
//!
//! # 4. Soundness (an `Unsatisfiable` verdict is true)
//!
//! Call a forest *satisfiable* when there is a model `I` of the ontology and a map `π`
//! from **all** forest nodes (blocked or not) into `Δ^I` with `π(n) ∈ C^I` for every
//! `C ∈ L(n)` and `(π(n), π(m)) ∈ S^I` for every edge `n –S→ m`. The initial forest is
//! satisfiable iff the input is: ABox roots carry exactly the (NNF'd,
//! equivalence-preserved) asserted facts; the fresh unconstrained root is always
//! satisfiable because Direct-Semantics domains are non-empty; the class-satisfiability
//! root encodes `O ∪ {C(a_fresh)}` as in §2. Every deterministic rule preserves forest
//! satisfiability: GCI- and ⊓-additions are entailed at `π(x)` (`I ⊨ Cᵢ ⊑ Dᵢ` makes
//! `Uᵢ` hold everywhere); a ∀-addition holds at `π(y)` because
//! `(π(x), π(y)) ∈ S^I ⊆ R^I` (`I` satisfies the role inclusions, hence their
//! composition `⊑*`); the ∃-rule extends `π` by mapping the fresh node to a witness of
//! `π(x) ∈ (∃R.C)^I`. For the ⊔-rule, some disjunct holds at `π(x)`, so **at least one
//! branch** preserves satisfiability. Because `π` covers blocked nodes too (§2: rules
//! keep firing there, and each addition is entailed at the node's `π`-image), a
//! satisfiable forest can never exhibit a clash *anywhere* — so abandoning a branch on
//! any clash is safe.
//!
//! ## Why backjumping is sound even when blocking changes
//!
//! Fix any model of the input including the optional class root. In the proof,
//! give each generated node a term `w_E(t)` for its parent's term `t` and the
//! generating existential `E = ∃R.C`. Interpret `w_E` by choosing an R-witness
//! in C whenever E holds, and an arbitrary domain element otherwise. This
//! extends every such model. A decision at stack level `i` assumes that its
//! chosen disjunct holds at the term of the node in that snapshot.
//!
//! **Invariant.** Each fact holds in every such expansion satisfying just the
//! decisions in its dependency set. Roots, root assertions and ABox edges have empty
//! support. A generated node, its edge and filler inherit E's support, by the
//! witness definition. Each `Uᵢ` inherits the node's support. The ⊓-rule copies
//! its premise's support. Both ∀ and ∀₊ (§5a) take the union of the restriction's
//! and the edge's supports. Any one proof suffices for a duplicate.
//! Blocking and the absence of an existing successor only decide
//! when to expand. Even if different choices suppress the expansion entirely,
//! the term still denotes a suitable witness whenever the supported E holds.
//! Thus no claim of replaying the same forest or preserving subset tests is needed.
//!
//! A choice starts with support for the disjunction of the remaining arms.
//! Trying a non-final arm adds its fresh level to that support. A clash refutes
//! the union of the two literal supports, or just the support of ⊥. If the
//! deepest implicated level is `i`, every later choice may be discarded. Under
//! the other clash assumptions the tried disjunct at `i` is false. Union those
//! assumptions with the saved support for the disjunction, which therefore
//! entails the remaining arms' disjunction. In particular the last arm follows
//! without another decision. A snapshot records the ends of the node, edge
//! and label addition lists. Nodes and edges only append, and a label keeps
//! its first proof. Facts share immutable, interned supports. For a label
//! empty at the choice, clearing the whole label undoes exactly its additions.
//! A nested choice sees that label as nonempty and logs individual additions.
//! Undoing in reverse order restores all facts and proofs before discarding
//! the suffix of the support table and reusing decision levels. An empty
//! clash support contradicts every expansion, so the input has no model. ∎
//!
//! # 5. Completeness (a `Satisfiable` verdict is true)
//!
//! `Satisfiable` is returned only from a quiescent, clash-free forest `F`. Build a
//! finite interpretation `I`: for a directly blocked node `m`, let `σ(m)` be its
//! blocker (nearest ancestor `x` with `L(m) ⊆ L(x)` on the final labels); for unblocked
//! `m`, `σ(m) = m`. Take `Δ` = the unblocked nodes of `F` (non-empty: roots are never
//! blocked and at least one root always exists); `A^I = {n ∈ Δ : A ∈ L(n)}`; each ABox
//! individual denotes its root; for every edge `n –S→ m` with `n ∈ Δ`, put
//! `(n, σ(m))` into `T^I` for every `T` with `S ⊑* T`. (This is total: if `n` is
//! unblocked, every strict ancestor of `m` is unblocked, so a blocked `m` is *directly*
//! blocked and its blocker lies on `n`'s path — unblocked, hence in `Δ`.) Then for
//! every `n ∈ Δ` and `D ∈ L(n)`: `n ∈ D^I`, by induction on `D`:
//!
//! - `⊤` trivially; `⊥ ∉ L(n)` and, for literals, `{A, ¬A} ⊄ L(n)` (clash-freeness)
//!   give `A`/`¬A` via the definition of `A^I`.
//! - `⊓`/`⊔`: `n` is unblocked and quiescent, so the conjuncts / a disjunct are in
//!   `L(n)`; induction.
//! - `∃R.C ∈ L(n)`: `n` is unblocked, so quiescence means some edge `n –S→ m` with
//!   `S ⊑* R` and `C ∈ L(m)` exists. Then `(n, σ(m)) ∈ R^I` and
//!   `C ∈ L(m) ⊆ L(σ(m))` — equality when `m` is unblocked, the *subset-blocking
//!   condition on the final labels* otherwise (this is why blocking is re-evaluated
//!   dynamically and never cached). Induction gives `σ(m) ∈ C^I`.
//! - `∀R.C ∈ L(n)`: every `R^I`-edge out of `n` is `(n, σ(m))` for an `F`-edge
//!   `n –S→ m` with `S ⊑* R`; quiescence of the ∀-rule (which fires into `m` whether or
//!   not `m` is blocked) put `C ∈ L(m) ⊆ L(σ(m))`; induction. **This is the step that
//!   needs the absence of inverse roles — see below.**
//!
//! The GCI-rule keeps every `Uᵢ` in every label, so by the above every element of `Δ`
//! satisfies every internalised GCI; role inclusions hold by the `⊑*`-closure in the
//! edge construction; ABox assertions hold at the (never redirected) roots. So
//! `I ⊨ O`, and for class satisfiability the fresh root witnesses `C^I ≠ ∅`. ∎
//!
//! ## Why SUBSET blocking suffices here — and would NOT with inverse roles
//!
//! (The load-bearing note; design record §3/§5. Cf. Baader & Sattler 2001 §5;
//! Horrocks & Sattler, *A Description Logic with Transitive and Inverse Roles and Role
//! Hierarchies*, J. Logic & Computation 9(3), 1999.)
//!
//! The construction above replaces a directly blocked node `m` by its blocker
//! `x = σ(m)`: it redirects `m`'s single incoming tree edge `n –S→ m` to `n –S→ x`.
//! Every obligation this redirect must honour flows **downward along the edge**: `n`'s
//! `∀`-constraints demand certain concepts at the edge target, and `L(m) ⊆ L(x)`
//! delivers exactly them, because the ∀-rule had already pushed each such concept into
//! `L(m)`. In ALCH **no construct propagates a constraint upward against edge
//! direction**: with only named roles, giving `x` a new incoming edge imposes nothing
//! on `x`, and `x`'s label imposes nothing on its new predecessor `n`. So the only
//! guarantee a blocker must give is "at least the blocked node's concepts" — a subset
//! test. This also covers a root acting as blocker: the redirect burdens it with
//! nothing.
//!
//! With inverse roles this breaks: `∀R⁻.E ∈ L(x)` imposes `E` on every
//! `R`-**predecessor** of `x`. In `F` that obligation was discharged against `x`'s own
//! predecessor, but the redirect gives `x` a *new* predecessor `n` that never saw it —
//! and `L(m) ⊆ L(x)` is the wrong direction to transfer `x`'s inverse obligations to
//! `m`'s context (nothing forces `∀R⁻.E ∈ L(m)`, let alone `E ∈ L(n)`). A `Satisfiable`
//! verdict would then no longer be true: subset blocking must be strengthened to at
//! least **equality** blocking for ALCI, and to pairwise/dynamic blocking once number
//! restrictions are added (Horrocks & Sattler 1999). That is exactly why inverse roles
//! are a deferred, separately-argued extension in the design record's deferral ledger
//! (§5), and why [`crate::model::ObjectPropertyExpression`] has no inverse variant for
//! this module to silently mis-handle. (Transitive roles, by contrast, are the
//! first-in-line extension: absent inverses they need a `∀₊`-propagation rule but no
//! blocking change — Horrocks & Sattler 1999; implemented behind the OPT-IN
//! `dl_transitive` feature and argued in full in §5a below, sq-zfwzq.)
//!
//! # 5a. Transitive roles — the opt-in `dl_transitive` extension (sq-zfwzq)
//!
//! Under the OPT-IN `dl_transitive` cargo feature (OFF by default; with it off this module
//! compiles to exactly the ALCH tableau above) the fragment grows by TRANSITIVE role
//! declarations `Trans(T)` (`owl:TransitiveProperty`, recorded by L1 as the feature-gated
//! `Axiom::TransitiveObjectProperty` variant — a code span, not a link, because the variant
//! is compiled out by default): ALCH + role hierarchies + transitivity — Horrocks &
//! Sattler's *S with role hierarchies* (SH without inverses), still **no** inverses, number
//! restrictions, or nominals (those stay fail-closed §5-ledger deferrals in BOTH feature
//! states). ONE completion rule is added (Horrocks & Sattler 1999; Baader & Sattler 2001
//! §5):
//!
//! - **∀₊-rule:** if `∀R.C ∈ L(x)`, there is an edge `x –S→ y`, and some **transitive**
//!   role `T` has `S ⊑* T` and `T ⊑* R`, and `∀T.C ∉ L(y)`: add `∀T.C` to `L(y)`.
//!
//! Like the ∀-rule it keeps firing into blocked nodes (the subset test must never see a
//! stale label). **Blocking is UNCHANGED** — ancestor subset blocking, gating only the
//! ∃-rule. That is the load-bearing Horrocks–Sattler claim, and it is *argued* below (the
//! soundness/completeness/termination deltas), not asserted.
//!
//! ## Termination (§3 extended)
//!
//! Extend the interned universe to the ∀₊-closure
//! `sub⁺(O) = sub(O) ∪ { ∀T.C : ∀R.C ∈ sub⁺(O), Trans(T), T ⊑* R }`. The fixpoint is
//! finite: every generated concept is `∀T.C` for a transitive input role `T` and the filler
//! `C` of a `∀`-member of `sub(O)`, so `|sub⁺(O)| ≤ |sub(O)| · (1 + |{T : Trans(T)}|)`;
//! chained generation closes after one round because `T' ⊑* T` and `T ⊑* R` give
//! `T' ⊑* R` (`⊑*` is transitive), so the `∀T'.C` a generated `∀T.C` would demand was
//! already generated from the original `∀R.C`. [`Preprocessor::finish`] pre-interns `sub⁺(O)` (the
//! §3-step-1 debug assertion is extended by the same seeds) and expansion still moves only
//! table indices — no rule can mint a concept outside `sub⁺(O)`. The ∀₊-rule is monotone
//! and self-extinguishing exactly like the ∀-rule, so §3 steps 2–4 go through verbatim with
//! `sub(O)` replaced by the finite `sub⁺(O)`: every tree path stays at most
//! `2^|sub⁺(O)| + 1` nodes deep and the search terminates on **every** input. ∎
//!
//! ## Soundness (§4 extended)
//!
//! With `I`, `π` as in §4, every model of a transitive input interprets `T^I` transitively.
//! Suppose the ∀₊-rule fires: `∀R.C ∈ L(x)`, edge `x –S→ y`, `Trans(T)`, `S ⊑* T ⊑* R`.
//! For any `T`-successor `z` of `π(y)`: `(π(x), π(y)) ∈ S^I ⊆ T^I` and `(π(y), z) ∈ T^I`,
//! so transitivity gives `(π(x), z) ∈ T^I ⊆ R^I`, hence `z ∈ C^I` from
//! `π(x) ∈ (∀R.C)^I`. So `π(y) ∈ (∀T.C)^I`: the addition is entailed at `π(y)` and forest
//! satisfiability is preserved; the rest of §4 is unchanged. ∎
//!
//! ## Completeness (§5 extended)
//!
//! The §5 construction must now interpret transitive roles transitively. From a quiescent,
//! clash-free forest define per role `R` the edge set
//! `E(R) = { (n, σ(m)) : n ∈ Δ, F-edge n –S→ m, S ⊑* R }` (exactly the §5 edges) and
//! interpret `R^I = E(R) ∪ ⋃ { E(T)⁺ : Trans(T), T ⊑* R }` (`⁺` = transitive closure).
//! Then (a) **role inclusions hold**: `R ⊑* Q` gives `E(R) ⊆ E(Q)` and every transitive
//! `T ⊑* R` also has `T ⊑* Q`, so `R^I ⊆ Q^I`; (b) **every transitive `T` is transitive
//! in `I`**: each `T' ⊑* T` gives `E(T') ⊆ E(T)`, hence `E(T')⁺ ⊆ E(T)⁺`, so
//! `T^I = E(T)⁺` — a transitive closure. The §5 induction changes in exactly one case,
//! `∀R.C ∈ L(n)` with `(n, z) ∈ R^I`:
//!
//! - `(n, z) ∈ E(R)`: as in §5 — quiescence of the ∀-rule put `C ∈ L(m) ⊆ L(σ(m))`.
//! - `(n, z) ∈ E(T)⁺`, `Trans(T)`, `T ⊑* R`: there is an `E(T)`-path
//!   `n = x₀ → x₁ → … → x_k = z` (`k ≥ 1`), each step `(xᵢ, xᵢ₊₁) = (xᵢ, σ(mᵢ))` for an
//!   `F`-edge `xᵢ –Sᵢ→ mᵢ` with `Sᵢ ⊑* T` and `xᵢ ∈ Δ`. If `k = 1`, the plain ∀-rule at
//!   `x₀ = n` (with `S₀ ⊑* T ⊑* R`) put `C ∈ L(m₀) ⊆ L(σ(m₀)) = L(z)`. Otherwise the
//!   ∀₊-rule at `n` (`S₀ ⊑* T`, `Trans(T)`, `T ⊑* R`) put `∀T.C ∈ L(m₀) ⊆ L(x₁)`, and
//!   inductively along the path: from `∀T.C ∈ L(xᵢ)` (`1 ≤ i < k`), the ∀₊-rule with
//!   `Sᵢ ⊑* T`, `Trans(T)`, `T ⊑* T` re-propagates `∀T.C ∈ L(mᵢ) ⊆ L(xᵢ₊₁)`, and at the
//!   final step the plain ∀-rule on `∀T.C ∈ L(x_{k−1})` puts
//!   `C ∈ L(m_{k−1}) ⊆ L(σ(m_{k−1})) = L(z)`. Induction on `C` finishes as in §5.
//!
//! Every obligation above transfers **downward** along an edge via `L(m) ⊆ L(σ(m))` — the
//! subset-blocking condition on the final labels — including the NEW `∀T.C` obligations the
//! ∀₊-rule pushed into every blocked node (it fires into blocked nodes, and subset blocking
//! is re-evaluated on current labels). Nothing propagates upward against edge direction, so
//! subset blocking remains sufficient — exactly the "absent inverses" proviso of Horrocks &
//! Sattler 1999; with inverses this section's argument would fail at the same point §5's
//! does. ∎
//!
//! # 6. Budgets and determinism
//!
//! Budgets are **deterministic counts only** ([`Budget`]): `max_nodes` bounds the total
//! number of forest nodes ever created over the whole search (roots included; never
//! decremented on backtracking), `max_rule_applications` bounds completion-rule
//! applications (including each ⊔-disjunct trial and re-applications after
//! backtracking). Exhaustion returns [`UnknownReason::ResourceBudget`] — **never a
//! verdict**. Wall-clock budgets are banned by design (design record §3: conformance
//! floors must be reproducible). All scan orders are fixed (nodes and edges in creation
//! order, label concepts in interning order, universal constraints in axiom order,
//! disjuncts left to right), so for a given [`crate::model::Ontology`] value and
//! [`Budget`] the outcome — including *which* budget trips — is identical on every run.
//!
//! # 7. Honest scope
//!
//! This module decides consistency / class satisfiability **only for the exact ALCH
//! fragment of §1** — extended by transitive roles per §5a when (and only when) the
//! opt-in `dl_transitive` feature is enabled — as delivered by the L1 structural model.
//! It is **not** an OWL 2 DL
//! reasoner, and no claim of soundness or completeness is made beyond the argued
//! fragment. Anything the L1 extractor could not map — genuinely out-of-fragment
//! constructs *or* malformed encodings — yields `Unknown(OutOfFragment)`, fail-closed,
//! before any reasoning. Within the fragment, the unique-name assumption is neither
//! made nor needed: no ALCH construct can force two individuals to be equal or
//! distinct, and the §5 construction simply keeps roots distinct. Concept
//! satisfiability w.r.t. general TBoxes in ALC is EXPTIME-complete (Schild's PDL
//! correspondence; *The Description Logic Handbook*, 2nd ed., ch. 2–3), and role
//! hierarchies do not change this; this implementation is a straightforward blocking
//! tableau and is **not** claimed worst-case optimal — the budgets exist to bound its
//! work deterministically.
//!
//! # 8. References
//!
//! - F. Baader, U. Sattler: *An Overview of Tableau Algorithms for Description
//!   Logics*. Studia Logica 69(1):5–40, 2001. (Completion rules, subset blocking for
//!   ALC with general TBoxes, termination/soundness/completeness scheme.)
//! - I. Horrocks, U. Sattler: *A Description Logic with Transitive and Inverse Roles
//!   and Role Hierarchies*. J. Logic & Computation 9(3):385–410, 1999. (Why inverses
//!   force stronger blocking; role hierarchies in the rules.)
//! - Baader, Calvanese, McGuinness, Nardi, Patel-Schneider (eds.): *The Description
//!   Logic Handbook*, 2nd ed., ch. 2–3 and 9. (ALC complexity, blocking and search.)
//! - `research/alch-backjumping.md` (the dependency proof for §4).
//! - W3C OWL 2 Direct Semantics (non-empty domains):
//!   `<https://www.w3.org/TR/owl2-direct-semantics/>`.
//! - In-repo: `research/owl2-direct-semantics-scoping.md` §3 (the spec this module
//!   implements) and §5 (the deferral ledger).

use crate::extract::ExtractError;
use crate::model::{Axiom, ClassExpression, Ontology};
use crate::nnf::{closure_refs, is_nnf, nnf, nnf_complement};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::Id;
use std::num::NonZeroUsize;

type Dep = crate::dependency::Dep<usize>;

// -------------------------------------------------------------------------------------------
// Public API
// -------------------------------------------------------------------------------------------

/// Deterministic, count-based work budget for one tableau run (module docs §6).
///
/// Both limits are counts of work performed across the WHOLE backtracking search and are
/// never decremented; exhaustion yields [`Verdict::Unknown`] with
/// [`UnknownReason::ResourceBudget`], never a verdict. Wall-clock budgets are banned by
/// design (they would make conformance floors non-reproducible).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// Maximum total number of forest nodes ever created (roots included). If the ABox
    /// alone needs more roots than this, the run returns `Unknown` immediately — unless
    /// the asserted facts already clash while seeding, in which case `Unsatisfiable` is
    /// returned first (the verdict is sound: a seed clash needs no further expansion).
    pub max_nodes: usize,
    /// Maximum total number of completion-rule applications, counting each concept
    /// addition, each ⊔-disjunct trial, and each ∃-expansion — including work re-done
    /// after backtracking.
    pub max_rule_applications: usize,
}

impl Default for Budget {
    /// Generous deterministic defaults for interactive use (10 000 nodes / 200 000 rule
    /// applications). The values are arbitrary counts, not tuned constants; callers with
    /// reproducibility requirements (e.g. conformance lanes) should pin their own.
    fn default() -> Budget {
        Budget {
            max_nodes: 10_000,
            max_rule_applications: 200_000,
        }
    }
}

/// Which count-based budget was exhausted (payload of [`UnknownReason::ResourceBudget`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExhaustedBudget {
    /// [`Budget::max_nodes`] was reached.
    Nodes,
    /// [`Budget::max_rule_applications`] was reached.
    RuleApplications,
}

/// Why the checker abstained ([`Verdict::Unknown`]). Fail-closed: neither reason ever
/// degrades into a verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnknownReason {
    /// The input RDF graph could not be mapped into the ALCH structural fragment by the
    /// L1 extractor — either a genuinely out-of-fragment construct (inverses,
    /// cardinality, nominals, datatypes, `sameAs`, …) or a malformed encoding. The
    /// payload is the rendered [`ExtractError`]. The tableau never ran: it must not
    /// reason over a graph it only partially understood.
    OutOfFragment(String),
    /// A deterministic count budget was exhausted mid-search (module docs §6). The
    /// partial search says nothing about consistency either way.
    ResourceBudget(ExhaustedBudget),
}

/// The tri-state outcome of a tableau run.
///
/// For [`consistency`], `Satisfiable` means the ontology is CONSISTENT and
/// `Unsatisfiable` means INCONSISTENT (an ontology is consistent iff its constraint
/// system is satisfiable). For [`class_satisfiability`], they mean the class is
/// satisfiable / unsatisfiable w.r.t. the ontology. Both verdicts are backed by the
/// module-doc argument (§4/§5) and are made ONLY within the ALCH fragment (§1/§7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// A model exists (ontology consistent / class satisfiable). True by §5.
    Satisfiable,
    /// No model exists (ontology inconsistent / class unsatisfiable). True by §4.
    Unsatisfiable,
    /// No verdict — out-of-fragment input or budget exhaustion; see [`UnknownReason`].
    Unknown(UnknownReason),
}

impl Verdict {
    /// `true` iff the verdict is [`Verdict::Satisfiable`].
    #[must_use]
    pub fn is_satisfiable(&self) -> bool {
        matches!(self, Verdict::Satisfiable)
    }

    /// `true` iff the verdict is [`Verdict::Unsatisfiable`].
    #[must_use]
    pub fn is_unsatisfiable(&self) -> bool {
        matches!(self, Verdict::Unsatisfiable)
    }

    /// `true` iff the checker abstained ([`Verdict::Unknown`]).
    #[must_use]
    pub fn is_unknown(&self) -> bool {
        matches!(self, Verdict::Unknown(_))
    }
}

/// Decide consistency of an ALCH structural ontology under a deterministic budget.
///
/// Returns [`Verdict::Satisfiable`] (consistent) or [`Verdict::Unsatisfiable`]
/// (inconsistent) — correct by the module-doc argument (§4/§5) — or
/// [`Verdict::Unknown`] with [`UnknownReason::ResourceBudget`] when the budget is
/// exhausted first. The input [`Ontology`] is already fragment-restricted by
/// construction (L1); RDF-level inputs should go through
/// [`consistency_from_extraction`] for the fail-closed out-of-fragment path.
///
/// The empty ontology is consistent. An ontology with an empty ABox is checked over a
/// single fresh root (Direct-Semantics domains are non-empty, so e.g. `⊤ ⊑ ⊥` with no
/// individuals is still inconsistent).
#[must_use]
pub fn consistency(onto: &Ontology, budget: Budget) -> Verdict {
    let mut input = Preprocessor::default();
    input.add(onto.axioms());
    input.decide(budget)
}

/// An ontology whose consistency together with further axioms is asked repeatedly. It is
/// preprocessed once, and each question copies only the interned form.
#[cfg(feature = "dispatch")]
pub(crate) struct Prepared(Preprocessor);

#[cfg(feature = "dispatch")]
impl Prepared {
    pub(crate) fn new(onto: &Ontology) -> Self {
        let mut input = Preprocessor::default();
        input.add(onto.axioms());
        Self(input)
    }

    /// [`consistency`] of the ontology with `additions` after its own axioms.
    pub(crate) fn consistency_with(&self, additions: &[Axiom], budget: Budget) -> Verdict {
        let mut input = self.0.clone();
        input.add(additions);
        input.decide(budget)
    }
}

/// Decide satisfiability of a class expression w.r.t. an ALCH structural ontology
/// (TBox + RBox + ABox) under a deterministic budget.
///
/// Implemented as consistency of `O ∪ {C(a_fresh)}` with `a_fresh` occurring nowhere
/// else — an exact reduction (module docs §2). Consequently, if the ontology itself is
/// inconsistent, EVERY class is unsatisfiable w.r.t. it, including `⊤`. `class` may be
/// any ALCH class expression; it is NNF'd internally.
#[must_use]
pub fn class_satisfiability(class: &ClassExpression, onto: &Ontology, budget: Budget) -> Verdict {
    let mut input = Preprocessor::default();
    input.add(onto.axioms());
    input.add_root(class);
    input.decide(budget)
}

/// Fail-closed entry point from an L1 extraction result (module docs §1/§7).
///
/// `Err(e)` — the RDF graph contains anything the ALCH mapping could not understand —
/// yields `Unknown(OutOfFragment)` carrying the rendered error, BEFORE any tableau
/// work: the checker never reasons over a graph it only partially understood. `Ok`
/// delegates to [`consistency`].
#[must_use]
pub fn consistency_from_extraction(
    result: &Result<Ontology, ExtractError>,
    budget: Budget,
) -> Verdict {
    match result {
        Ok(onto) => consistency(onto, budget),
        Err(e) => Verdict::Unknown(UnknownReason::OutOfFragment(format!("{}", e))),
    }
}

// -------------------------------------------------------------------------------------------
// Interned concept table
// -------------------------------------------------------------------------------------------

/// Index into [`System::shapes`] — an interned NNF class expression.
type ConceptId = u32;

/// The decomposed shape of an interned NNF concept. Children are interned ids, so the
/// completion rules never re-examine expression trees (and can never mint a concept
/// outside the pre-interned closure — termination step 1).
#[derive(Clone, PartialEq, Eq, Hash)]
enum Shape {
    /// A named class and its complement, if interned.
    Atom(Option<ConceptId>),
    /// ⊤.
    Top,
    /// ⊥ — its presence in any label is a clash.
    Bottom,
    /// `¬A` for the named-class concept with the given id (NNF guarantees the inner
    /// expression is named).
    NegAtom(ConceptId),
    /// `C₁ ⊓ … ⊓ Cₙ`.
    And(Vec<ConceptId>),
    /// Disjuncts in source order.
    Or(Box<[ConceptId]>),
    /// `∃R.C` over the named property `R`.
    Exists(Id, ConceptId),
    /// `∀R.C` over the named property `R`.
    ForAll(Id, ConceptId),
}

/// What makes two concepts the same. Children are ids, so the table stays linear in the
/// number of distinct concepts however deep they nest.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Class(Id),
    /// Any shape but [`Shape::Atom`], which does not name its class.
    Shape(Shape),
}

/// The preprocessed, immutable constraint system one tableau run works over.
#[derive(Clone, Default)]
struct System {
    /// Interned concept shapes; `ConceptId` indexes this.
    shapes: Vec<Shape>,
    /// Structural deduplication, during preprocessing only.
    ids: FxHashMap<Key, ConceptId>,
    /// Internalised GCI constraints `Uᵢ`, deduplicated, in axiom order.
    universals: Vec<ConceptId>,
    /// Strict super-roles per role (transitive closure of `rdfs:subPropertyOf`);
    /// reflexivity is handled in [`System::is_subrole`].
    super_roles: FxHashMap<Id, FxHashSet<Id>>,
    /// Roles asserted transitive (`Trans(T)`; module docs §5a). sq-zfwzq.
    #[cfg(feature = "dl_transitive")]
    transitive_roles: FxHashSet<Id>,
    /// ∀₊-propagation table (module docs §5a): the interned id of each `∀R.C` ↦ the
    /// `(T, id of ∀T.C)` pairs for every transitive `T ⊑* R`, in ascending-`T` order
    /// (deterministic scan order, §6). Built once in `Preprocessor::finish` over the pre-interned
    /// `sub⁺(O)` closure; empty when the input declares no transitive role.
    #[cfg(feature = "dl_transitive")]
    forall_plus: FxHashMap<ConceptId, Vec<(Id, ConceptId)>>,
}

impl System {
    /// Interns a normalised tree. Only the closure cross-check keeps the tree itself.
    fn seed(&mut self, ce: ClassExpression, seeds: &mut Vec<ClassExpression>) -> ConceptId {
        let cid = self.intern(&ce);
        if cfg!(debug_assertions) {
            seeds.push(ce);
        }
        cid
    }

    /// Intern an NNF class expression, recursively interning its subexpressions.
    fn intern(&mut self, ce: &ClassExpression) -> ConceptId {
        let mut child = |m: &ClassExpression| self.intern(m);
        let shape = match ce {
            ClassExpression::Class(id) => return self.intern_key(Key::Class(*id)),
            ClassExpression::Thing => Shape::Top,
            ClassExpression::Nothing => Shape::Bottom,
            ClassExpression::ObjectIntersectionOf(members) => {
                Shape::And(members.iter().map(child).collect())
            }
            ClassExpression::ObjectUnionOf(members) => {
                Shape::Or(members.iter().map(child).collect())
            }
            ClassExpression::ObjectComplementOf(inner) => {
                debug_assert!(
                    matches!(inner.as_ref(), ClassExpression::Class(_)),
                    "tableau interner requires NNF input"
                );
                Shape::NegAtom(child(inner))
            }
            ClassExpression::ObjectSomeValuesFrom(p, filler) => {
                Shape::Exists(p.named(), child(filler))
            }
            ClassExpression::ObjectAllValuesFrom(p, filler) => {
                Shape::ForAll(p.named(), child(filler))
            }
        };
        self.intern_key(Key::Shape(shape))
    }

    fn intern_key(&mut self, key: Key) -> ConceptId {
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let shape = match &key {
            Key::Class(_) => Shape::Atom(None),
            Key::Shape(shape) => shape.clone(),
        };
        let id = self.shapes.len() as ConceptId;
        if let Shape::NegAtom(atom) = &shape {
            let Shape::Atom(complement) = &mut self.shapes[*atom as usize] else {
                unreachable!("NNF only negates atoms")
            };
            *complement = Some(id);
        }
        self.shapes.push(shape);
        self.ids.insert(key, id);
        id
    }

    /// `true` iff `sub ⊑* sup` in the reflexive-transitive role closure.
    fn is_subrole(&self, sub: Id, sup: Id) -> bool {
        sub == sup
            || self
                .super_roles
                .get(&sub)
                .is_some_and(|sups| sups.contains(&sup))
    }
}

// -------------------------------------------------------------------------------------------
// Completion forest
// -------------------------------------------------------------------------------------------

/// One forest node: a label (interned concepts, ordered by interning index for
/// deterministic iteration) and an optional tree parent (`None` = root).
#[derive(Clone, Default)]
struct Node {
    label: Vec<ConceptId>,
    parent: Option<NonZeroUsize>,
    /// One-based index into the forest's sparse proof records.
    deps: Option<NonZeroUsize>,
}

impl Node {
    fn parent(&self) -> Option<usize> {
        self.parent.map(|p| p.get() - 1)
    }

    fn position(&self, cid: ConceptId) -> Result<usize, usize> {
        self.label.binary_search(&cid)
    }

    fn contains(&self, cid: ConceptId) -> bool {
        self.position(cid).is_ok()
    }

    fn insert(&mut self, i: usize, cid: ConceptId) {
        if self.label.capacity() == 0 {
            // A singleton assertion or existential filler needs just one slot.
            self.label = vec![cid];
        } else {
            self.label.insert(i, cid);
        }
    }
}

/// A one-based handle. Zero denotes the unconditional proof without allocating.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Support(usize);

impl Support {
    const EMPTY: Self = Self(0);
}

#[derive(Clone, Default)]
struct Supports {
    ids: FxHashMap<Dep, Support>,
    sets: Vec<Dep>,
}

impl Supports {
    fn intern(&mut self, dep: Dep) -> Support {
        if dep.is_empty() {
            return Support::EMPTY;
        }
        *self.ids.entry(dep).or_insert_with_key(|key| {
            self.sets.push(key.clone());
            Support(self.sets.len())
        })
    }

    fn get(&self, id: Support) -> Dep {
        if id == Support::EMPTY {
            Dep::default()
        } else {
            self.sets[id.0 - 1].clone()
        }
    }

    fn union(&mut self, a: Support, b: Support) -> Support {
        if b == Support::EMPTY || a == b {
            a
        } else if a == Support::EMPTY {
            b
        } else {
            self.intern(self.get(a).union(&self.get(b)))
        }
    }

    fn truncate(&mut self, len: usize) {
        for key in self.sets.drain(len..) {
            self.ids.remove(&key);
        }
    }
}

/// The first fact supplies the common support. On generated nodes this is
/// always the existential filler and thus also the incoming edge's support.
#[derive(Clone)]
struct Dependencies {
    common: Support,
    exceptions: Vec<(ConceptId, Support)>,
    /// Trail length after logging a clear for this label, or zero.
    clear_at: usize,
}

/// Lengths of append-only storage at the start of a trial.
#[derive(Clone, Copy, Default)]
struct Snapshot {
    nodes: usize,
    edges: usize,
    trail: usize,
    proofs: usize,
    supports: usize,
}

/// The completion forest of one search branch: nodes in creation order, plus ALL edges
/// (root–root ABox edges and ∃-generated tree edges) as `(source, role, target)`.
#[derive(Clone, Default)]
struct Forest {
    nodes: Vec<Node>,
    edges: Vec<(usize, Id, usize)>,
    supports: Supports,
    proofs: Vec<Dependencies>,
    saved: Snapshot,
    /// None clears a label that was empty at the last choice.
    trail: Vec<(usize, Option<ConceptId>)>,
}

impl Forest {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            nodes: self.nodes.len(),
            edges: self.edges.len(),
            trail: self.trail.len(),
            proofs: self.proofs.len(),
            supports: self.supports.sets.len(),
        }
    }

    fn dependencies(&self, n: usize) -> Option<&Dependencies> {
        self.nodes[n].deps.map(|d| &self.proofs[d.get() - 1])
    }

    fn origin(&self, n: usize) -> Support {
        if self.nodes[n].parent.is_none() {
            return Support::EMPTY;
        }
        self.dependencies(n).map_or(Support::EMPTY, |d| d.common)
    }

    fn support(&self, n: usize, cid: ConceptId) -> Support {
        let Some(deps) = self.dependencies(n) else {
            return Support::EMPTY;
        };
        deps.exceptions
            .iter()
            .find(|&&(c, _)| c == cid)
            .map_or(deps.common, |&(_, dep)| dep)
    }

    /// Keep the first justification. A clash needs both sides of a complementary pair.
    fn add(&mut self, n: usize, cid: ConceptId, dep: Support, sys: &System) -> Option<Dep> {
        let complement = match sys.shapes[cid as usize] {
            Shape::Bottom => return Some(self.supports.get(dep)),
            Shape::Atom(complement) => complement,
            Shape::NegAtom(atom) => Some(atom),
            _ => None,
        };
        if let Some(c) = complement.filter(|&c| self.nodes[n].contains(c)) {
            return Some(
                self.supports
                    .get(dep)
                    .union(&self.supports.get(self.support(n, c))),
            );
        }
        let node = &mut self.nodes[n];
        let i = node.position(cid).err()?;
        let empty = node.label.is_empty();
        node.insert(i, cid);
        if node.deps.is_none() && dep == Support::EMPTY && n >= self.saved.nodes {
            return None;
        }
        let index = node.deps.get_or_insert_with(|| {
            self.proofs.push(Dependencies {
                common: if empty { dep } else { Support::EMPTY },
                exceptions: Vec::new(),
                clear_at: 0,
            });
            NonZeroUsize::new(self.proofs.len()).unwrap()
        });
        let deps = &mut self.proofs[index.get() - 1];
        if dep != deps.common {
            deps.exceptions.push((cid, dep));
        }
        // A clear logged since this snapshot already covers the whole label.
        // A clear before it belongs to an outer choice and must survive a retry.
        if n < self.saved.nodes && deps.clear_at <= self.saved.trail {
            self.trail.push((n, (!empty).then_some(cid)));
            if empty {
                deps.clear_at = self.trail.len();
            }
        }
        None
    }

    fn restore(&mut self, saved: Snapshot) {
        // Undo nested additions before clearing a formerly empty label.
        for (n, cid) in self.trail.drain(saved.trail..).rev() {
            let node = &mut self.nodes[n];
            if let Some(c) = cid {
                node.label
                    .remove(node.position(c).expect("trailed concept"));
                // Exceptions append in insertion order. If this whole record
                // postdates the snapshot it may already have been detached.
                if let Some(index) = node.deps {
                    let deps = &mut self.proofs[index.get() - 1];
                    if deps.exceptions.last().is_some_and(|&(id, _)| id == c) {
                        deps.exceptions.pop();
                    }
                }
            } else {
                node.label.clear();
            }
            if node.deps.is_some_and(|d| d.get() > saved.proofs) {
                node.deps = None;
            }
        }
        self.nodes.truncate(saved.nodes);
        self.edges.truncate(saved.edges);
        self.proofs.truncate(saved.proofs);
        self.supports.truncate(saved.supports);
    }

    /// Ancestor subset blocking, evaluated on the CURRENT labels (module docs §2): `y`
    /// is blocked iff some non-root node `v` on the tree path root‥y (including `y`)
    /// has an ancestor `x` with `L(v) ⊆ L(x)`. Roots are never blocked.
    fn is_blocked(&self, y: usize) -> bool {
        let mut v = y;
        loop {
            let Some(parent) = self.nodes[v].parent() else {
                return false; // reached the root: no more non-root nodes on the path
            };
            let mut x = Some(parent);
            while let Some(xi) = x {
                // Only concepts participate in blocking, never their justifications.
                let label = &self.nodes[v].label;
                let ancestor = &self.nodes[xi];
                if label.len() <= ancestor.label.len()
                    && label.iter().all(|&c| ancestor.contains(c))
                {
                    return true;
                }
                x = self.nodes[xi].parent();
            }
            v = parent;
        }
    }
}

// -------------------------------------------------------------------------------------------
// Preprocessing (module docs §2)
// -------------------------------------------------------------------------------------------

/// Builds the constraint system and the initial forest, axiom by axiom.
#[derive(Clone, Default)]
struct Preprocessor {
    sys: System,
    forest: Forest,
    /// The root of each named individual.
    roots: FxHashMap<Id, usize>,
    universal_set: FxHashSet<ConceptId>,
    /// The asserted super-properties of each role.
    direct: FxHashMap<Id, FxHashSet<Id>>,
    /// The expressions interned so far, for the closure cross-check (§3 step 1).
    seeds: Vec<ClassExpression>,
    /// The asserted ABox facts alone are contradictory ({A(a), ¬A(a)} or ⊥(a)).
    seed_clash: bool,
}

impl Preprocessor {
    fn root_of(&mut self, ind: Id) -> usize {
        *self.roots.entry(ind).or_insert_with(|| {
            self.forest.nodes.push(Node::default());
            self.forest.nodes.len() - 1
        })
    }

    /// Internalises `sub ⊑ sup`.
    fn add_gci(&mut self, sub: &ClassExpression, sup: &ClassExpression) {
        let u = ClassExpression::ObjectUnionOf(vec![nnf_complement(sub), nnf(sup)]);
        let cid = self.sys.seed(u, &mut self.seeds);
        if self.universal_set.insert(cid) {
            self.sys.universals.push(cid);
        }
    }

    /// Labels root `n` with `class`.
    fn assert_class(&mut self, n: usize, class: &ClassExpression) {
        let cid = self.sys.seed(nnf(class), &mut self.seeds);
        let clash = self.forest.add(n, cid, Support::EMPTY, &self.sys);
        self.seed_clash |= clash.is_some();
    }

    /// A fresh root for class satisfiability.
    fn add_root(&mut self, class: &ClassExpression) {
        self.forest.nodes.push(Node::default());
        self.assert_class(self.forest.nodes.len() - 1, class);
    }

    /// Internalises every axiom in order, including each direction of ≡.
    fn add(&mut self, axioms: &[Axiom]) {
        for axiom in axioms {
            match axiom {
                Axiom::SubClassOf { sub, sup } => self.add_gci(sub, sup),
                Axiom::EquivalentClasses(left, right) => {
                    self.add_gci(left, right);
                    self.add_gci(right, left);
                }
                Axiom::DisjointClasses(left, right) => {
                    // left ⊓ right ⊑ ⊥ (design record §3 desugaring).
                    let both =
                        ClassExpression::ObjectIntersectionOf(vec![left.clone(), right.clone()]);
                    self.add_gci(&both, &ClassExpression::Nothing);
                }
                Axiom::SubObjectPropertyOf { sub, sup } => {
                    self.direct
                        .entry(sub.named())
                        .or_default()
                        .insert(sup.named());
                }
                // sq-zfwzq (opt-in `dl_transitive`): record `Trans(T)` declarations for
                // the ∀₊-rule (module docs §5a).
                #[cfg(feature = "dl_transitive")]
                Axiom::TransitiveObjectProperty { property } => {
                    self.sys.transitive_roles.insert(property.named());
                }
                Axiom::ObjectPropertyDomain { property, domain } => {
                    // ∃R.⊤ ⊑ domain.
                    let some_top = ClassExpression::some(property.named(), ClassExpression::Thing);
                    self.add_gci(&some_top, domain);
                }
                Axiom::ObjectPropertyRange { property, range } => {
                    // ⊤ ⊑ ∀R.range.
                    let all_range = ClassExpression::only(property.named(), range.clone());
                    self.add_gci(&ClassExpression::Thing, &all_range);
                }
                Axiom::ClassAssertion { class, individual } => {
                    let n = self.root_of(*individual);
                    self.assert_class(n, class);
                }
                Axiom::ObjectPropertyAssertion {
                    property,
                    source,
                    target,
                } => {
                    let s = self.root_of(*source);
                    let t = self.root_of(*target);
                    self.forest.edges.push((s, property.named(), t));
                }
            }
        }
    }

    fn decide(self, budget: Budget) -> Verdict {
        let (sys, forest, seed_clash) = self.finish();
        if seed_clash {
            return Verdict::Unsatisfiable;
        }
        run(&sys, forest, budget)
    }

    /// Completes the tables that depend on all axioms. Returns `(system, forest,
    /// seed_clash)`.
    fn finish(self) -> (System, Forest, bool) {
        let Self {
            mut sys,
            mut forest,
            direct,
            seeds,
            seed_clash,
            ..
        } = self;
        // The transitive role closure.
        for &start in direct.keys() {
            let mut reach: FxHashSet<Id> = FxHashSet::default();
            let mut work: Vec<Id> = direct[&start].iter().copied().collect();
            while let Some(next) = work.pop() {
                if reach.insert(next) {
                    if let Some(sups) = direct.get(&next) {
                        work.extend(sups.iter().copied());
                    }
                }
            }
            sys.super_roles.insert(start, reach);
        }
        // The non-empty-domain root (module docs §2).
        if forest.nodes.is_empty() {
            forest.nodes.push(Node::default());
        }

        // §3 step 1, enforced structurally: the interner holds EXACTLY the (NNF)
        // subexpression closure of the seeds, and expansion below moves only indices.
        debug_assert!(
            seeds.iter().all(is_nnf),
            "preprocessing must emit NNF seeds"
        );
        debug_assert_eq!(
            closure_refs(&seeds).len(),
            sys.shapes.len(),
            "interned table must equal the subexpression closure of the seeds"
        );

        // sq-zfwzq (opt-in `dl_transitive`): pre-intern the ∀₊-closure `sub⁺(O)` and
        // build the ∀₊-propagation table (module docs §5a). For every `∀R.C` in the closure and
        // every transitive `T ⊑* R`, the ∀₊-rule may add `∀T.C`, so that concept must be part of
        // the interned universe BEFORE expansion (termination step 1 stays structural: the rules
        // move only indices). Generated `∀T.C` concepts are themselves processed (their own
        // table entries: `T' ⊑* T` transitive), to the finite fixpoint argued in §5a — at most
        // one `∀T.C` per (transitive role, ∀-filler) pair. Deterministic: the transitive roles
        // are scanned in ascending id order and the worklist starts in interning order.
        #[cfg(feature = "dl_transitive")]
        {
            let mut trans_sorted: Vec<Id> = sys.transitive_roles.iter().copied().collect();
            trans_sorted.sort_unstable();
            if !trans_sorted.is_empty() {
                let mut work: Vec<ConceptId> = (0..sys.shapes.len() as ConceptId).collect();
                while let Some(parent) = work.pop() {
                    let Shape::ForAll(r, filler) = sys.shapes[parent as usize] else {
                        continue;
                    };
                    let mut entries: Vec<(Id, ConceptId)> = Vec::new();
                    for &t in &trans_sorted {
                        if sys.is_subrole(t, r) {
                            let known = sys.shapes.len();
                            let tid = sys.intern_key(Key::Shape(Shape::ForAll(t, filler)));
                            if sys.shapes.len() > known {
                                // A new concept needs its own ∀₊ entries.
                                work.push(tid);
                            }
                            entries.push((t, tid));
                        }
                    }
                    if !entries.is_empty() {
                        sys.forall_plus.insert(parent, entries);
                    }
                }
            }
        }

        // Expansion uses only interned ids. Release the keys before allocating successors
        // and choice points.
        sys.ids = FxHashMap::default();
        (sys, forest, seed_clash)
    }
}

// -------------------------------------------------------------------------------------------
// The search (module docs §2/§6)
// -------------------------------------------------------------------------------------------

/// Monotone work counters for one whole search (never decremented on backtracking).
struct Search {
    budget: Budget,
    nodes_created: usize,
    rules_applied: usize,
}

impl Search {
    fn count_rule(&mut self) -> Result<(), ExhaustedBudget> {
        if self.rules_applied >= self.budget.max_rule_applications {
            return Err(ExhaustedBudget::RuleApplications);
        }
        self.rules_applied += 1;
        Ok(())
    }

    fn count_node(&mut self) -> Result<(), ExhaustedBudget> {
        if self.nodes_created >= self.budget.max_nodes {
            return Err(ExhaustedBudget::Nodes);
        }
        self.nodes_created += 1;
        Ok(())
    }
}

/// What one saturation pass over a branch ended in.
enum Step<'a> {
    /// No rule applicable: quiescent, clash-free — Satisfiable (module docs §5).
    Quiescent,
    /// A clash: this branch is dead (module docs §4).
    Clash(Dep),
    /// A ⊔-rule needs a choice: branch over `disjuncts` at `node`.
    Choice {
        node: usize,
        disjuncts: &'a [ConceptId],
        dep: Dep,
    },
}

/// Saturate GCIs, ⊓ and ∀, then surface the first ⊔-choice,
/// else apply the first unblocked ∃ and repeat, else report quiescence. Scan orders are
/// fixed for determinism (module docs §6).
fn saturate<'a>(
    f: &mut Forest,
    sys: &'a System,
    s: &mut Search,
) -> Result<Step<'a>, ExhaustedBudget> {
    // Reuse scratch space for rules that can change the label being scanned.
    let mut ids = Vec::new();
    loop {
        // Saved nodes already carry every GCI. New nodes are discarded on
        // rollback, so these insertions need no undo entries. Only the arms
        // of an internalised GCI (a disjunction) can clash. The GCI inherits
        // the common support of the node's filler (empty for roots).
        if !sys.universals.is_empty() {
            for node in &mut f.nodes[f.saved.nodes..] {
                for &u in &sys.universals {
                    if let Err(i) = node.position(u) {
                        s.count_rule()?;
                        node.insert(i, u);
                    }
                }
            }
        }
        // No more nodes are created until the ∃-rule below.
        let mut changed = true;
        while changed {
            changed = false;
            // ⊓-rule.
            for n in 0..f.nodes.len() {
                ids.clear();
                ids.extend_from_slice(&f.nodes[n].label);
                for &cid in &ids {
                    let Shape::And(members) = &sys.shapes[cid as usize] else {
                        continue;
                    };
                    let mut support = None;
                    for &m in members {
                        if !f.nodes[n].contains(m) {
                            s.count_rule()?;
                            // Reserve once, on the first missing conjunct. A later
                            // pass over a saturated label must not grow it again.
                            let dep = support.get_or_insert_with(|| {
                                let node = &mut f.nodes[n];
                                node.label.reserve_exact(
                                    members.len().min(sys.shapes.len() - node.label.len()),
                                );
                                f.support(n, cid)
                            });
                            if let Some(clash) = f.add(n, m, *dep, sys) {
                                return Ok(Step::Clash(clash));
                            }
                            changed = true;
                        }
                    }
                }
            }
            // ∀-rule, matched modulo the role hierarchy; fires into blocked nodes too
            // (module docs §2: the subset test must never see a stale label).
            for ei in 0..f.edges.len() {
                let (src, role, tgt) = f.edges[ei];
                ids.clear();
                ids.extend_from_slice(&f.nodes[src].label);
                for &cid in &ids {
                    let Shape::ForAll(r, filler) = sys.shapes[cid as usize] else {
                        continue;
                    };
                    let consequences = std::iter::once((r, filler));
                    // ∀₊ has precisely the same premises as ∀, with a different
                    // role test and conclusion precomputed in §5a.
                    #[cfg(feature = "dl_transitive")]
                    let consequences = consequences
                        .chain(sys.forall_plus.get(&cid).into_iter().flatten().copied());
                    for (required, conclusion) in consequences {
                        if sys.is_subrole(role, required) && !f.nodes[tgt].contains(conclusion) {
                            s.count_rule()?;
                            let dep = f.supports.union(f.support(src, cid), f.origin(tgt));
                            if let Some(clash) = f.add(tgt, conclusion, dep, sys) {
                                return Ok(Step::Clash(clash));
                            }
                            changed = true;
                        }
                    }
                }
            }
        }
        // ⊔-rule: first unresolved disjunction in scan order.
        for (n, node) in f.nodes.iter().enumerate() {
            for &cid in &node.label {
                if let Shape::Or(arms) = &sys.shapes[cid as usize] {
                    if arms.is_empty() {
                        return Ok(Step::Clash(f.supports.get(f.support(n, cid))));
                    }
                    if !arms.iter().any(|m| node.contains(*m)) {
                        return Ok(Step::Choice {
                            node: n,
                            disjuncts: arms,
                            dep: f.supports.get(f.support(n, cid)),
                        });
                    }
                }
            }
        }
        // ∃-rule: first unsatisfied existential on an UNBLOCKED node (the only rule
        // blocking gates; blocking evaluated on current labels, right now).
        let mut expanded = false;
        'nodes: for n in 0..f.nodes.len() {
            for &cid in &f.nodes[n].label {
                if let Shape::Exists(r, filler) = &sys.shapes[cid as usize] {
                    let (r, filler) = (*r, *filler);
                    let satisfied = f.edges.iter().any(|&(src, erole, tgt)| {
                        src == n && sys.is_subrole(erole, r) && f.nodes[tgt].contains(filler)
                    });
                    if satisfied || f.is_blocked(n) {
                        continue;
                    }
                    s.count_rule()?;
                    s.count_node()?;
                    let fresh = f.nodes.len();
                    let origin = f.support(n, cid);
                    let child = Node {
                        parent: NonZeroUsize::new(n + 1),
                        ..Node::default()
                    };
                    f.nodes.push(child);
                    f.edges.push((n, r, fresh));
                    if let Some(clash) = f.add(fresh, filler, origin, sys) {
                        return Ok(Step::Clash(clash));
                    }
                    expanded = true;
                    break 'nodes;
                }
            }
        }
        if !expanded {
            return Ok(Step::Quiescent);
        }
        // A fresh node exists: re-run the deterministic rules over it.
    }
}

/// A suspended disjunction. Its last alternative is forced by the disjunction
/// and the refutations of all earlier alternatives (module docs §4).
struct ChoicePoint<'a> {
    snapshot: Snapshot,
    node: usize,
    disjuncts: &'a [ConceptId],
    next: usize,
    dep: Dep,
}

fn run(sys: &System, mut forest: Forest, budget: Budget) -> Verdict {
    if forest.nodes.len() > budget.max_nodes {
        return Verdict::Unknown(UnknownReason::ResourceBudget(ExhaustedBudget::Nodes));
    }
    let mut s = Search {
        budget,
        nodes_created: forest.nodes.len(),
        rules_applied: 0,
    };
    search(sys, &mut forest, &mut s)
        .unwrap_or_else(|b| Verdict::Unknown(UnknownReason::ResourceBudget(b)))
}

fn search(sys: &System, forest: &mut Forest, s: &mut Search) -> Result<Verdict, ExhaustedBudget> {
    let mut stack: Vec<ChoicePoint> = Vec::new();
    let mut step = saturate(forest, sys, s)?;
    loop {
        let mut choice = match step {
            Step::Quiescent => return Ok(Verdict::Satisfiable),
            Step::Choice {
                node,
                disjuncts,
                dep,
            } => ChoicePoint {
                snapshot: forest.snapshot(),
                node,
                disjuncts,
                next: 0,
                dep,
            },
            Step::Clash(clash) => {
                let Some(&level) = clash.items().last() else {
                    return Ok(Verdict::Unsatisfiable);
                };
                // Later choices cannot repair this clash. Discharge the failed
                // assumption but keep every earlier premise of its refutation.
                stack.truncate(level + 1);
                let mut choice = stack.pop().expect("clash refers to a live choice");
                forest.restore(choice.snapshot);
                choice.dep = choice.dep.union(&clash.without(level));
                choice
            }
        };
        let node = choice.node;
        let disjunct = choice.disjuncts[choice.next];
        choice.next += 1;
        s.count_rule()?;
        let dep = if choice.next == choice.disjuncts.len() {
            choice.dep
        } else {
            let dep = choice.dep.union(&Dep::single(stack.len()));
            stack.push(choice);
            dep
        };
        forest.saved = stack.last().map_or_else(Snapshot::default, |c| c.snapshot);
        let dep = forest.supports.intern(dep);
        step = match forest.add(node, disjunct, dep, sys) {
            Some(clash) => Step::Clash(clash),
            None => saturate(forest, sys, s)?,
        };
    }
}

// -------------------------------------------------------------------------------------------
// Direct unit tests (the integration suite lives in tests/tableau.rs)
// -------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ClassExpression as CE;

    fn preprocess(onto: &Ontology) -> (System, Forest, bool) {
        let mut input = Preprocessor::default();
        input.add(onto.axioms());
        input.finish()
    }

    const A: Id = 1;
    const B: Id = 2;

    fn subclass(sub: CE, sup: CE) -> Axiom {
        Axiom::SubClassOf { sub, sup }
    }

    fn assert_class(class: CE, individual: Id) -> Axiom {
        Axiom::ClassAssertion { class, individual }
    }

    fn onto(axioms: Vec<Axiom>) -> Ontology {
        Ontology { axioms }
    }

    fn start_search(o: &Ontology) -> (System, Forest, Search) {
        let (sys, forest, clash) = preprocess(o);
        assert!(!clash);
        let search = Search {
            budget: Budget::default(),
            nodes_created: forest.nodes.len(),
            rules_applied: 0,
        };
        (sys, forest, search)
    }

    #[test]
    fn verdict_predicates() {
        assert!(Verdict::Satisfiable.is_satisfiable());
        assert!(!Verdict::Satisfiable.is_unsatisfiable());
        assert!(Verdict::Unsatisfiable.is_unsatisfiable());
        assert!(!Verdict::Unsatisfiable.is_unknown());
        let u = Verdict::Unknown(UnknownReason::ResourceBudget(ExhaustedBudget::Nodes));
        assert!(u.is_unknown());
        assert!(!u.is_satisfiable());
    }

    #[test]
    fn budget_default_is_positive_and_copy() {
        let b = Budget::default();
        assert!(b.max_nodes > 0);
        assert!(b.max_rule_applications > 0);
        let c = b; // Copy
        assert_eq!(b, c);
    }

    /// Every question starts from the ontology alone, whatever was asked before it.
    #[cfg(feature = "dispatch")]
    #[test]
    fn prepared_questions_do_not_see_each_other() {
        use crate::model::ObjectPropertyExpression as OPE;
        const R: Id = 3;
        const S: Id = 4;
        const X: Id = 5;
        const Y: Id = 6;
        let premise = vec![
            subclass(CE::Class(A), CE::Class(B)),
            Axiom::SubObjectPropertyOf {
                sub: OPE::ObjectProperty(R),
                sup: OPE::ObjectProperty(S),
            },
            assert_class(CE::Class(A), X),
            assert_class(CE::only(S, CE::Class(A)), X),
        ];
        let not = |c| CE::ObjectComplementOf(Box::new(CE::Class(c)));
        let edge = |property| Axiom::ObjectPropertyAssertion {
            property: OPE::ObjectProperty(property),
            source: X,
            target: Y,
        };
        let questions = [
            vec![],
            vec![assert_class(not(B), X)],
            vec![assert_class(not(B), Y)],
            vec![edge(R), assert_class(not(B), Y)],
            vec![edge(R)],
            vec![subclass(CE::Class(B), CE::Nothing)],
            vec![assert_class(not(B), Y)],
        ];
        let base = onto(premise.clone());
        let prepared = Prepared::new(&base);
        let mut inconsistent = 0;
        for additions in questions {
            let whole = onto([premise.clone(), additions.clone()].concat());
            let expected = consistency(&whole, Budget::default());
            inconsistent += usize::from(expected.is_unsatisfiable());
            assert_eq!(
                prepared.consistency_with(&additions, Budget::default()),
                expected,
                "{additions:?}"
            );
        }
        assert_eq!(inconsistent, 3);
    }

    #[test]
    fn plain_assertions_need_only_singleton_labels() {
        let mut o = onto(
            (1000..9000)
                .map(|i| assert_class(CE::Class(A), i))
                .collect(),
        );
        assert_eq!(consistency(&o, Budget::default()), Verdict::Satisfiable);

        // A repeated assertion needs neither a new node nor a second proof.
        let roots = o.axioms.len();
        o.axioms.push(assert_class(CE::Class(A), 8999));
        let (_, forest, clash) = preprocess(&o);
        assert!(!clash);
        assert_eq!(forest.nodes.len(), roots);
        for node in &forest.nodes {
            assert_eq!(node.label.len(), 1);
            assert_eq!(node.label.capacity(), node.label.len());
            assert!(node.deps.is_none());
        }

        // Reusing a root must still detect a clash with its first assertion.
        let negative = CE::ObjectComplementOf(Box::new(CE::Class(A)));
        o.axioms.push(assert_class(negative, 8999));
        assert_eq!(consistency(&o, Budget::default()), Verdict::Unsatisfiable);
    }

    fn with_targets(classes: Vec<CE>, count: Id) -> Ontology {
        let mut o = onto(classes.into_iter().map(|c| assert_class(c, 500)).collect());
        for target in 1000..1000 + count {
            o.axioms.push(Axiom::ObjectPropertyAssertion {
                property: crate::model::ObjectPropertyExpression::ObjectProperty(100),
                source: 500,
                target,
            });
        }
        o
    }

    #[test]
    fn propagated_conjunctions_need_only_the_expanded_concept_ids() {
        let members = (1..=8).map(CE::Class).collect();
        let o = with_targets(vec![CE::only(100, CE::ObjectIntersectionOf(members))], 1000);
        let (sys, mut forest, mut search) = start_search(&o);
        assert!(matches!(
            saturate(&mut forest, &sys, &mut search),
            Ok(Step::Quiescent)
        ));
        assert_eq!(forest.nodes.len(), 1001);
        assert_eq!(search.rules_applied, 1000 * 9);
        for node in &forest.nodes[1..] {
            assert_eq!(node.label.len(), 9);
            assert_eq!(node.label.capacity(), node.label.len());
            assert_eq!(size_of_val(&node.label[0]), size_of::<ConceptId>());
            assert!(node.deps.is_none());
        }
        // Keep the node itself within the original label and parent layout.
        assert!(size_of::<Node>() <= size_of::<(Vec<ConceptId>, Option<usize>)>());
    }

    #[test]
    fn chosen_restriction_shares_one_support_and_one_undo_per_empty_target() {
        let conjunction = CE::ObjectIntersectionOf((1..=8).map(CE::Class).collect());
        for (filler, width) in [(CE::Class(A), 1), (conjunction, 9)] {
            let union =
                CE::ObjectUnionOf(vec![CE::only(100, filler), CE::only(100, CE::Class(90))]);
            let o = with_targets(vec![union], 1000);
            let (sys, mut f, mut s) = start_search(&o);
            let before = f.snapshot();
            assert_eq!(search(&sys, &mut f, &mut s), Ok(Verdict::Satisfiable));
            let shared = f.support(1, f.nodes[1].label[0]);
            assert_eq!(f.supports.get(shared).items(), &[0]);
            assert_eq!(f.supports.sets, [Dep::single(0)]);
            assert_eq!(f.trail.len(), 1 + 1000);
            for n in 1..f.nodes.len() {
                let node = &f.nodes[n];
                assert_eq!(node.label.len(), width);
                assert!(node.label.iter().all(|&c| f.support(n, c) == shared));
                assert_eq!(f.dependencies(n).unwrap().exceptions.capacity(), 0);
            }
            f.restore(before);
            assert!(f.nodes[1..]
                .iter()
                .all(|n| n.label.is_empty() && n.deps.is_none()));
            assert!(f.supports.sets.is_empty() && f.supports.ids.is_empty());

            let exact = Budget {
                max_nodes: 1001,
                max_rule_applications: 1 + 1000 * width,
            };
            assert_eq!(consistency(&o, exact), Verdict::Satisfiable);
            let mut short = exact;
            short.max_nodes -= 1;
            assert_eq!(
                consistency(&o, short),
                Verdict::Unknown(UnknownReason::ResourceBudget(ExhaustedBudget::Nodes))
            );
            short = exact;
            short.max_rule_applications -= 1;
            assert_eq!(
                consistency(&o, short),
                Verdict::Unknown(UnknownReason::ResourceBudget(
                    ExhaustedBudget::RuleApplications
                ))
            );
        }
    }

    #[test]
    fn inner_retry_preserves_the_outer_label_and_replaces_the_exception() {
        // A comes from the outer choice. B arrives before ¬A clashes, then
        // the forced arm derives B again under only the outer assumption.
        let only = |c| CE::only(100, c);
        let outer = CE::ObjectUnionOf(vec![only(CE::Class(A)), CE::Thing]);
        let both = CE::ObjectIntersectionOf(vec![
            CE::Class(B),
            CE::ObjectComplementOf(Box::new(CE::Class(A))),
        ]);
        let inner = CE::ObjectUnionOf(vec![only(both), only(CE::Class(B))]);
        let o = with_targets(vec![outer, inner], 1);
        let (sys, mut f, mut s) = start_search(&o);
        let before = f.snapshot();
        assert_eq!(search(&sys, &mut f, &mut s), Ok(Verdict::Satisfiable));
        assert_eq!(s.rules_applied, 8); // Includes the failed restriction and both conjuncts.
        assert_eq!(f.nodes[1].label.len(), 2);
        assert!(f.dependencies(1).unwrap().exceptions.is_empty());
        for &cid in &f.nodes[1].label {
            assert!(matches!(sys.shapes[cid as usize], Shape::Atom(_)));
            assert_eq!(f.supports.get(f.support(1, cid)).items(), &[0]);
        }
        assert_eq!(f.trail.len(), 3); // Two arms at the source, one clear at the target.
        f.restore(before);
        assert!(f.nodes[1].label.is_empty());
    }

    #[test]
    fn restrictions_share_support_but_only_generated_edges_contribute_to_it() {
        // The first choice supplies A on either kind of target. Only the
        // generated edge depends on it when propagating B and C.
        let trial = |c| CE::ObjectUnionOf(vec![c, CE::Thing]);
        let second = trial(CE::ObjectIntersectionOf(vec![
            CE::only(100, CE::Class(B)),
            CE::only(100, CE::Class(3)),
        ]));
        let asserted = with_targets(vec![trial(CE::only(100, CE::Class(A))), second.clone()], 1);
        let generated = onto(vec![
            assert_class(trial(CE::some(100, CE::Class(A))), 500),
            assert_class(second, 500),
            // An unconditional restriction still needs the edge's support.
            assert_class(CE::only(100, CE::Class(4)), 500),
        ]);
        for (o, expected, count) in [(asserted, &[1][..], 3), (generated, &[0, 1][..], 4)] {
            let (sys, mut f, mut s) = start_search(&o);
            assert_eq!(search(&sys, &mut f, &mut s), Ok(Verdict::Satisfiable));
            assert_eq!(f.nodes[1].label.len(), count);
            let proofs = f.dependencies(1).unwrap();
            assert_eq!(f.supports.get(proofs.common).items(), &[0]);
            assert_eq!(proofs.exceptions.len(), 2);
            let union = proofs.exceptions[0].1;
            assert_eq!(f.supports.get(union).items(), expected);
            assert_eq!(proofs.exceptions[1].1, union);
        }
    }

    #[test]
    fn retry_removes_the_old_support_before_reusing_a_concept() {
        // The first arm derives B before clashing with A. The forced arm
        // derives B again, this time without the discarded decision.
        let not = |id| CE::ObjectComplementOf(Box::new(CE::Class(id)));
        let union = CE::ObjectUnionOf(vec![
            CE::ObjectIntersectionOf(vec![CE::Class(B), not(A)]),
            CE::ObjectIntersectionOf(vec![CE::Class(B), not(B)]),
        ]);
        let o = onto(vec![
            assert_class(CE::Class(A), 100),
            assert_class(union, 100),
        ]);
        let (sys, mut forest, mut search) = start_search(&o);
        let Step::Choice {
            node, disjuncts, ..
        } = saturate(&mut forest, &sys, &mut search).unwrap()
        else {
            panic!("expected the asserted union");
        };
        forest.saved = forest.snapshot();
        let first = forest.supports.intern(Dep::single(0));
        assert!(forest.add(node, disjuncts[0], first, &sys).is_none());
        assert!(
            matches!(saturate(&mut forest, &sys, &mut search), Ok(Step::Clash(d)) if d == Dep::single(0))
        );
        // Only the chosen arm and B depend on the trial.
        assert_eq!(forest.proofs[0].exceptions.len(), 2);
        forest.restore(forest.saved);
        assert!(forest.nodes[node].deps.is_none());
        forest.saved = Snapshot::default();
        assert!(forest
            .add(node, disjuncts[1], Support::EMPTY, &sys)
            .is_none());
        assert!(
            matches!(saturate(&mut forest, &sys, &mut search), Ok(Step::Clash(d)) if d.is_empty())
        );
        assert_eq!(consistency(&o, Budget::default()), Verdict::Unsatisfiable);
    }

    #[test]
    fn consistency_direct_sat_and_unsat() {
        // Empty ontology: consistent (checked over the fresh non-empty-domain root).
        assert_eq!(
            consistency(&onto(vec![]), Budget::default()),
            Verdict::Satisfiable
        );
        // a : A with A ⊑ ⊥: inconsistent.
        let o = onto(vec![
            subclass(CE::Class(A), CE::Nothing),
            assert_class(CE::Class(A), 100),
        ]);
        assert_eq!(consistency(&o, Budget::default()), Verdict::Unsatisfiable);
    }

    #[test]
    fn class_satisfiability_direct() {
        // A w.r.t. {A ⊑ ⊥}: unsatisfiable.
        let o = onto(vec![subclass(CE::Class(A), CE::Nothing)]);
        assert_eq!(
            class_satisfiability(&CE::Class(A), &o, Budget::default()),
            Verdict::Unsatisfiable
        );
        // A w.r.t. {A ⊑ B}: satisfiable.
        let o = onto(vec![subclass(CE::Class(A), CE::Class(B))]);
        assert_eq!(
            class_satisfiability(&CE::Class(A), &o, Budget::default()),
            Verdict::Satisfiable
        );
        // ⊥ is unsatisfiable w.r.t. anything (seed clash path).
        assert_eq!(
            class_satisfiability(&CE::Nothing, &onto(vec![]), Budget::default()),
            Verdict::Unsatisfiable
        );
    }

    #[test]
    fn consistency_from_extraction_direct() {
        // Extraction failure: fail-closed Unknown(OutOfFragment), never a verdict.
        let err: Result<Ontology, ExtractError> =
            Err(ExtractError::OutOfFragment("owl:inverseOf".into()));
        match consistency_from_extraction(&err, Budget::default()) {
            Verdict::Unknown(UnknownReason::OutOfFragment(msg)) => {
                assert!(
                    msg.contains("owl:inverseOf"),
                    "diagnostic must carry the cause"
                );
            }
            other => panic!("expected Unknown(OutOfFragment), got {:?}", other),
        }
        // Ok delegates to consistency().
        let ok: Result<Ontology, ExtractError> = Ok(onto(vec![]));
        assert_eq!(
            consistency_from_extraction(&ok, Budget::default()),
            Verdict::Satisfiable
        );
    }

    #[test]
    fn nested_input_exercises_closure_interner_alignment() {
        // Deeply nested NNF-relevant input: the debug_assert in `finish` cross-checks
        // the interner against nnf::subexpression_closure on this run.
        let complex = CE::ObjectComplementOf(Box::new(CE::ObjectIntersectionOf(vec![
            CE::Class(A),
            CE::some(10, CE::ObjectUnionOf(vec![CE::Class(B), CE::Thing])),
        ])));
        let o = onto(vec![
            subclass(CE::Class(A), complex.clone()),
            Axiom::EquivalentClasses(CE::Class(B), CE::only(10, CE::Class(A))),
            assert_class(complex, 100),
        ]);
        // Verdict value is not the point here; it must simply be a verdict, not a panic.
        let v = consistency(&o, Budget::default());
        assert!(v.is_satisfiable() || v.is_unsatisfiable());
    }
}
