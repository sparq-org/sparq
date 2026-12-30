#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)] // sq-pbz04.4.1: this crate has zero `unsafe`.

//! For [OWL 2 Profiles](https://www.w3.org/TR/owl2-profiles/), run [`owl2dl::extract()`],
//! [`owl2dl::check_dl`] and [`owl2dl::check_profiles`] on the same input. The profile
//! report covers the full structural model and retains incomplete DL checks.
//!
//! The separate ALCH path starts with [`extract()`] and [`model`]. Its [`profile`]
//! grammar checks route the input to a reasoner. The L3 ALCH tableau uses [`nnf`]
//! and [`tableau`]. The opt-in `dispatch` feature adds RL and EL reasoners and
//! the L4 `check::DirectChecker` with entailment by refutation. The `dispatch_ql`
//! feature adds the DL-Lite_R consistency checker from `sparq-reason-ql`.
//! Without it the QL branch abstains (`QlConsistencyPending`).
//!
//! ## L4 fragment dispatch guards
//!
//! **Fragment dispatch (L4, bead sq-pbz04.4.4, feature `dispatch`):**
//! `check::DirectChecker::consistency` dispatches an extracted ontology to the first matching
//! branch — **RL** (`sparq-reason` materialization + clash scan; `Inconsistent` sound via *checked*
//! Theorem PR1 preconditions, `Consistent` only past a divergence guard over the constructs
//! implicated in the documented RL rule-set divergences), **EL** (`sparq-reason-el` classification;
//! verdicts only for a pure ⊤-free EL+⊥ TBox with zero skipped axioms), **QL** (opt-in
//! `dispatch_ql`, sq-fj8lj: `sparq-reason-ql`'s DL-Lite_R violation-query checker, whose OWN
//! capture accounting owns the verdict; without it, always `Unknown(QlConsistencyPending)`), or the
//! **ALCH tableau** (complete for the fragment).
//!
//! A profile branch that ABSTAINS falls through to that tableau (sq-pbz04.4.8) — sound with no new
//! argument, since every L1-extracted ontology is inside the ALCH fragment by construction; a
//! branch that DECIDED is never preempted, and an abstaining tableau returns the branch's own
//! reason unchanged. Punned input falls through too (#4588): OWL 2 DL allows it, and the tableau
//! keeps the uses of an IRI apart as the Direct Semantics does. A graph with a pun OWL 2 DL
//! forbids, with reserved vocabulary as an entity, or with triples the RDF mapping does not read
//! is no OWL 2 DL ontology and gets no verdict from any branch (#7691).
//!
//! What all of these abstain on, L1 refusals included, is asked of the OWL 2 DL hypertableau
//! ([`owl2dl`], branch `OwlDlHypertableau`) under the same budget times ten; its own abstention
//! leaves the first one in place.
//!
//! The **empty built-in roles** `owl:bottomObjectProperty` / `owl:bottomDataProperty` are decided
//! by the checker (#4762): its extraction rewrites `∃⊥.C` to `⊥`, `∀⊥.C` to `⊤`, an assertion over
//! them to `⊥(a)`, and drops `⊥ ⊑ r`, then hands that ontology straight to the tableau (never to a
//! profile branch, which would re-read the raw triples); the public `extract()` still refuses them,
//! as it does `owl:topObjectProperty` / `owl:topDataProperty`. The checker decides the top object
//! property and the other uses of ⊥ (as a super-property, `rdfs:domain`/`rdfs:range` on it) with
//! the hypertableau.
//!
//! `check::DirectChecker::entailment` decides premise ⊨ conclusion per conclusion-axiom by sound
//! refutation encodings on the tableau (GCI / class-assertion / the fresh-class trick, its
//! sq-pbz04.4.9 role-subsumption lift for `SubObjectPropertyOf`, the sq-zfwzq transitivity lift
//! when enabled, + the record's desugarings); a future unencoded kind abstains.
//!
//! A **blank-node individual in the conclusion is read EXISTENTIALLY** (sq-pbz04.4.13): a
//! tree-shaped anonymous assertion set rolls up into an `∃`-class assertion decided soundly, and a
//! non-rollable shape (shared / cyclic / nominal / free-root) abstains
//! `ConclusionAnonymousIndividual` — never a skolem-constant `NotEntailed`.
//!
//! A refutation that exhausts the tableau's deterministic count budget — and ONLY then — is
//! re-asked of the RL/EL branches under their own unchanged guards (sq-pbz04.4.10): strictly
//! abstention-reducing, it can replace `Unknown(ResourceBudget)` with a definitive verdict but
//! never widen one a guard refused.
//!
//! Every verdict carries its producing `Branch`; every guard fails closed (`Unknown(reason)`, never
//! a guess). The `dispatch` feature pulls `sparq-reason` + `sparq-reason-el` as optional deps —
//! **off by default**, so L1–L3 stay dependency-light.

mod dependency;
pub mod extract;
pub mod model;

pub mod nnf;
pub mod owl2dl;
pub mod profile;
pub mod render;
pub mod tableau;

// sq-pbz04.4.4 (L4): the fragment-dispatch checker, compiled ONLY under the
// `dispatch` feature so the L1–L3 layers stay dependency-light (design record §6).
#[cfg(feature = "dispatch")]
pub mod check;

#[doc(inline)]
pub use extract::{extract, ExtractError};
#[doc(inline)]
pub use model::{Axiom, ClassExpression, ObjectPropertyExpression, Ontology};
// sq-pbz04.4.7: forward RDF renderer (diagnostic / round-trip aid).
#[doc(inline)]
pub use render::{render_to_triples, render_to_turtle, triples_to_turtle};
#[cfg(feature = "dispatch")]
#[doc(inline)]
pub use check::DirectChecker;
