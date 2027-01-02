// sq-6y92 — the end-to-end federated MPC pipeline driver: the GLUE
// that composes holder → share → join → secure-threshold → reconstruct →
// ProofStatement into ONE worked federated response for the four-flatmates use case.
//! The end-to-end federated MPC pipeline driver (architecture §4.3 steps 1–6).
//!
//! Everything below COMPOSES the existing primitives — it invents no crypto. The
//! pieces already exist in isolation ([`crate::holder`], [`crate::shamir`],
//! [`crate::join`], [`crate::compare`], [`crate::proof`]) and are individually
//! tested; what was missing — and what this module supplies — is the *driver*
//! that runs them as one federated response for the driving **four-flatmates**
//! scenario (architecture §2; Wright CEUR Vol-4085).
//!
//! ## The worked scenario (architecture §4.3 steps 1–6)
//!
//! Four flatmates share one flat. Each holds an issuer-signed credential carrying
//! (a) a PUBLIC, disclosed global-IRI fact — they are a member of the SAME flat
//! `ex:flat` — and (b) a PRIVATE salary that must NEVER leave the holder. A
//! landlord (the verifier) asks one federated question:
//!
//! - *Which credential-holders are members of `ex:flat`?* (a disclosed-key join
//!   over the global IRI — answerable in the clear, convention #4), AND
//! - *Is the flat's cumulative salary `> £100k`?* (a secure threshold over the
//!   per-holder private salaries that opens ONLY the verdict bit — the exact
//!   total is never reconstructed, disclosure-minimisation).
//!
//! The driver runs all six §4.3 steps:
//!
//! 1. **Holders** ([`crate::holder::Holder`]) — each flatmate's wallet is its own
//!    [`sparq_core::Graph`]; raw graphs never leave (§4.2 minimise sharing).
//! 2. **Share / evaluate** — the PRIVATE salary of each holder is secret-shared
//!    via the Shamir backend ([`MpcBackend::share_private_input`]),
//!    while the DISCLOSED membership fact is evaluated locally
//!    ([`crate::holder::Holder::evaluate_local`]).
//! 3. **Join** ([`crate::join::DisclosedKeyJoin`]) — fold the disclosed-key joins
//!    over the global-IRI key. **The driver decides PER-OPERATOR disclosed-vs-
//!    hidden routing** ([`OperatorRouting`], RQ2a): the membership IRIs join in
//!    the clear; the salary values stay secret-shared and route into the MPC.
//! 4. **Secure aggregate + threshold** — [`MpcBackend::run_secure`]
//!    sums the hidden salary shares (free local addition), then
//!    [`crate::compare::disclose_threshold_verdict`] opens ONLY the `> £100k` bit
//!    (secure-threshold, sq-rrz4) — the exact sum is never an output.
//! 5. **Reconstruct** — the disclosed federated join result (the membership
//!    multiset) is the disclosed answer alongside the verdict bit.
//! 6. **ProofStatement** ([`crate::proof::ProofStatement`]) — assemble a REAL
//!    statement whose `disclosed_result` is byte-equal to a plaintext union-store
//!    evaluation of the SAME federated query. `proof.prove` STAYS the honest
//!    [`MpcError::NotYetImplemented`] stub (this glue is crypto-free + fork-
//!    invariant to Q1/Q2); the driver assembles the statement STRUCTURE with the
//!    real disclosed result — it does NOT fake a proof.
//!
//! ## Per-operator disclosed-vs-hidden routing (RQ2a) — the load-bearing decision
//!
//! §4.3 step 3 says: decide PER OPERATOR what is disclosed vs hidden. This driver
//! makes that decision explicit and inspectable in [`FederatedResponse::routing`]:
//!
//! - The **membership join** is over a global IRI (§2 convention #6) whose
//!   bound values are DISCLOSED, so it is a crypto-free plaintext equi-join
//!   OUTSIDE the cryptographic core ([`crate::join::DisclosedKeyJoin`], convention
//!   #4). Routed `Disclosed`.
//! - The **salary aggregate + threshold** is over PRIVATE per-source values that
//!   must never leave a source, so it enters the MPC: secret-shared sum
//!   ([`MpcBackend::run_secure`]) then a secure comparison that
//!   opens only the verdict ([`crate::compare`]). Routed `Hidden`.
//!
//! The routing is fixed ([`federated_routing`]). The driver takes no routing, so a plan from the
//! (untrusted, §4.1) planner only describes a run if it has this one; `accept_plan` in
//! `sparq-fedplan-mpc` refuses any other. [`run_federated_by_pattern`] takes one thing from a
//! plan: which holders to ask for each triple pattern. The disclosed-key join independently
//! checks that the key is present, and the differential-vs-union-store test is the correctness
//! anchor.
//!
//! ## Security tier (stated, not papered over)
//!
//! Honest-majority, semi-honest — exactly [`crate::shamir::ShamirBackend`]'s tier,
//! inherited unchanged (the driver adds no new crypto assumption). The threshold
//! comparison is reported [`crate::backend::OperatorClass::Comparison`] (semi-
//! honest-only); the disclosed-key join is crypto-free. Malicious hardening
//! (IT-MACs / verifiable resharing) and the collaborative ZK proof (Q1, M4) are
//! the SAME deferred seams the rest of the crate documents — see
//! [`FederatedResponse::statement`] / [`crate::proof`].

use crate::backend::{MpcBackend, OperatorClass};
use crate::federated_binding::{SeenChallenges, VerifierChallenge};
use crate::field::Fp;
use crate::holder::Holder;
use crate::join::{canonicalize_rows, DisclosedKeyJoin, GlobalJoin, JoinPlan};
use crate::partial::{HolderId, MpcError, PartialResult};
use crate::proof::ProofStatement;
use crate::randomness::DistributedRandomness;
use crate::shamir::ShamirBackend;
use crate::signed_outcome::{
    accept_commitments, commit_inputs, query_digest, result_digest, statement_digest,
    HolderPublicKey, HolderSigningKey, InputOpening, RunTerms, SignedOutcome,
};
use crate::wan::{self, ThresholdProtocol};
use oxrdf::{BlankNode, NamedOrBlankNode, Term, Triple, Variable};
use spargebra::algebra::GraphPattern;
use spargebra::term::{NamedNodePattern, TermPattern, TriplePattern};
use spargebra::{Query, SparqlParser};
use std::collections::HashSet;
use zeroize::Zeroizing;

/// Where ONE operator of the federated query is routed under the disclosure-
/// minimisation rule (architecture §4.3 step 3 / RQ2a). This is the explicit,
/// inspectable per-operator decision the driver makes — the load-bearing part of
/// the §4.3 protocol that nothing previously composed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Routing {
    /// The operator's bound values are DISCLOSED (a global IRI), so it is computed
    /// in the CLEAR, outside the cryptographic core (convention #4). Crypto-free,
    /// invariant to the Q1/Q2 forks.
    Disclosed,
    /// The operator's values are PRIVATE and must never leave a source, so it runs
    /// inside the MPC (secret-shared). Carries the [`OperatorClass`] so the caller
    /// can read off the exact per-operator security tier via
    /// [`MpcBackend::operator_security`].
    Hidden(OperatorClass),
}

/// One per-operator routing decision in the federated plan: a human label for the
/// operator + where it is routed. Surfaced in [`FederatedResponse::routing`] so the
/// disclosed-vs-hidden split (RQ2a) is auditable, not implicit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorRouting {
    /// Human-readable name of the operator (e.g. `"membership-join"`,
    /// `"salary-threshold"`).
    pub operator: String,
    /// Where it is routed (disclosed-in-the-clear vs hidden-in-MPC).
    pub routing: Routing,
}

/// The predicate that every run of this module sums: each holder's value of it is a private
/// input. [`federated_routing`] hides the two operators that read it.
pub const FEDERATED_PRIVATE_INPUT: &str = "http://ex/salary";

/// How every run of this module routes its operators: it discloses the results of the holders'
/// fragments and joins them in the clear, and it sums the private inputs of **all** holders and
/// compares the sum with `threshold` inside the MPC.
///
/// The routing is fixed: no plan changes it. A party that accepts a plan has to compare the
/// plan with this first (`accept_plan` in `sparq-fedplan-mpc` does so).
pub fn federated_routing(threshold: u64) -> Vec<OperatorRouting> {
    vec![
        OperatorRouting {
            operator: "membership-join (global-IRI key-on-key)".into(),
            routing: Routing::Disclosed,
        },
        OperatorRouting {
            operator: "salary-cumulative-sum".into(),
            routing: Routing::Hidden(OperatorClass::LinearAggregate),
        },
        OperatorRouting {
            operator: format!("salary-threshold (> {threshold})"),
            routing: Routing::Hidden(OperatorClass::Comparison),
        },
    ]
}

/// One flatmate's input to the federation: an identity, the holder's own wallet
/// (a [`Holder`] over its private [`sparq_core::Graph`]), the SELECT fragment it
/// discloses locally, and the issuer key its credential is signed under (the
/// attestation key-set `K` the eventual collaborative proof binds membership to —
/// convention #3).
///
/// The holder's graph carries BOTH a disclosed public fact about the shared flat
/// (keyed on the global IRI) and the private salary; the driver routes them
/// per-operator. Each flatmate's `disclosed_fragment` projects the shared
/// global-IRI join key plus the holder-specific disclosed column(s) — so the
/// cross-holder combine is a genuine disclosed-key equi-join (holders sharing
/// only the key, exactly the [`crate::join::DisclosedKeyJoin`] shape), NOT a
/// trivial same-schema union. (§4.3 step 1: each holder answers what it can over
/// its own data, and fragments may differ per holder.)
pub struct Flatmate<'a> {
    /// This flatmate's holder (its private wallet + identity).
    pub holder: Holder,
    /// The SELECT fragment this holder evaluates LOCALLY to disclose its public
    /// row. Must project the global-IRI join key. The PRIVATE salary is NOT in
    /// this fragment (it is secret-shared separately).
    pub disclosed_fragment: &'a str,
    /// The issuer key id this flatmate's credential is signed under. Collected
    /// into the [`ProofStatement::disclosed_key_set`] `K` (the attestation half is
    /// gated on ZK-remediation #3 — modelled as opaque key ids at this tier).
    pub issuer_key: String,
}

/// The configuration of one federated query over the four flatmates.
///
/// This is the (untrusted, §4.1) planner's output, made into typed data: the
/// disclosed membership fragment each holder evaluates locally, the global-IRI
/// join key, and the public £100k threshold. The driver does not trust it for
/// soundness — the disclosed-key join independently re-checks the key and the
/// differential-vs-union-store test anchors correctness.
pub struct FederatedQuery<'a> {
    /// The global-IRI variable the disclosed-key join folds on (convention #6).
    pub join_var: Variable,
    /// The full federated query text. This module does NOT normalize or
    /// canonicalize it — it is used VERBATIM as the union-store query in the
    /// differential and stored verbatim as [`ProofStatement::query`]. Any
    /// canonicalization the (deferred) proof's query-text digest needs is the
    /// CALLER's responsibility; it is not performed here.
    pub federated_query: &'a str,
    /// The public threshold for the secure cumulative-salary comparison (e.g.
    /// `100_000`). Only the boolean `cumulative > threshold` verdict is disclosed.
    pub threshold: u64,
    /// Further public values that a signed run binds, such as the digests of a query plan.
    /// Use `&[]` if there are none.
    ///
    /// [`signed_run_terms`] and every signed check add them to the query digest, in this order,
    /// after the threshold and the join variable. The digest covers the length of each one, so
    /// two different lists never give the same input to the hash. [`run_federated`] ignores
    /// them. They change no result: the parties only confirm that they agree on them.
    pub public_parameters: &'a [&'a [u8]],
}

/// The one verifiable federated response the driver produces (architecture §4.3
/// step 6). Carries the disclosed result, the threshold verdict bit, the explicit
/// per-operator routing, and the assembled [`ProofStatement`] — but NO proof (the
/// collaborative proof stays the honest stub; see [`Self::statement`]).
#[derive(Debug, Clone)]
pub struct FederatedResponse {
    /// The DISCLOSED federated join result — the membership multiset, computed in
    /// the clear via [`DisclosedKeyJoin`] (§4.3 step 5). Byte-equal to the
    /// plaintext union-store evaluation of [`FederatedQuery::federated_query`]
    /// (the differential correctness anchor).
    pub disclosed_result: PartialResult,
    /// The £100k threshold verdict: `cumulative_salary > threshold`. Computed via
    /// the secure comparison ([`crate::compare::disclose_threshold_verdict`]) opening
    /// ONLY this bit — the exact cumulative salary is NEVER reconstructed across
    /// the API boundary.
    pub over_threshold: bool,
    /// The disclosed-property partial carrying the verdict bit as a one-cell
    /// `?over_threshold` boolean (the shape a verifier recomputes the FILTER over).
    pub verdict_partial: PartialResult,
    /// The explicit per-operator disclosed-vs-hidden routing (RQ2a) — the
    /// load-bearing decision §4.3 step 3 makes.
    pub routing: Vec<OperatorRouting>,
    /// The assembled [`ProofStatement`] whose `disclosed_result` is byte-equal to
    /// the plaintext union-store evaluation. This is the STRUCTURE the (deferred)
    /// collaborative proof's public inputs will bind; assembling it is crypto-free.
    /// `proof.prove` stays [`MpcError::NotYetImplemented`] — the driver does NOT
    /// fake a proof.
    pub statement: ProofStatement,
}

impl FederatedResponse {
    /// The cumulative-salary verdict bit (`true` iff `> threshold`). Convenience
    /// accessor; the bit is the only thing the threshold operator discloses.
    pub fn verdict(&self) -> bool {
        self.over_threshold
    }
}

/// **The federated MPC pipeline entry point (architecture §4.3 steps 1–6).**
///
/// Compose the existing primitives into ONE worked federated response for the
/// four-flatmates scenario. This is the GLUE the bead (sq-6y92) asks for — it
/// invents no crypto:
///
/// 1. **holders** evaluate their disclosed membership fragment locally; their
///    PRIVATE salaries are secret-shared ([`MpcBackend::share_private_input`]). Blank nodes
///    get new labels, so those of two holders never join.
/// 2. **join** — the disclosed-key membership join folds over the global IRI
///    (`Disclosed` routing); the salary aggregate is routed `Hidden`.
/// 3. **secure aggregate** — [`MpcBackend::run_secure`] sums the hidden salary
///    shares; [`crate::compare::disclose_threshold_verdict`] opens ONLY the `> threshold`
///    bit.
/// 4. **reconstruct** — the disclosed join result + the verdict bit.
/// 5. **ProofStatement** — assembled with the real disclosed result; the proof
///    itself is the honest stub.
///
/// ## Preconditions (fail-closed, not guessed)
/// - `flatmates` must be non-empty, and the backend needs at least as many compute
///   parties as there are flatmates, because each flatmate is one of them. Any further
///   parties have no input: they hold shares and compute, which is how two holders can
///   run with an honest majority of three. Such a party counts towards `t` like any
///   other, so with `t = 1` it must not collude with either holder. Too few parties, and
///   fewer than three, is a descriptive [`MpcError::Protocol`], not a silent wrong
///   answer.
/// - The secure comparison needs `n >= 2t+1` (a multiplication chain); the
///   honest-majority constructor guarantees it, and [`crate::compare`] re-checks
///   fail-closed.
///
/// ## Security tier
/// Honest-majority, semi-honest (the [`ShamirBackend`] tier, unchanged). Returns
/// the per-operator routing so the caller can read the exact tier per operator.
pub fn run_federated(
    backend: &ShamirBackend,
    flatmates: &[Flatmate<'_>],
    query: &FederatedQuery<'_>,
) -> Result<FederatedResponse, MpcError> {
    run_federated_with(backend, flatmates, query, &ThresholdProtocol::Default)
}

/// [`run_federated`] with a chosen protocol for the threshold verdict. The answer is the same
/// for every choice; the rounds and the messages differ. See [`crate::wan`].
pub fn run_federated_with(
    backend: &ShamirBackend,
    flatmates: &[Flatmate<'_>],
    query: &FederatedQuery<'_>,
    threshold_protocol: &ThresholdProtocol,
) -> Result<FederatedResponse, MpcError> {
    require_enough_parties(backend, flatmates)?;
    let private_inputs = private_inputs(backend, flatmates)?;
    evaluate(
        backend,
        None,
        flatmates,
        &private_inputs,
        query,
        threshold_protocol,
        None,
    )
}

/// [`run_federated`] for a query in which several flatmates can answer one triple pattern.
///
/// `asked` has one entry for each triple pattern of
/// [`federated_query`](FederatedQuery::federated_query), in the order of the text: the holders
/// that evaluate this pattern and disclose their rows for it. Nobody else evaluates it, and no
/// [`disclosed_fragment`](Flatmate::disclosed_fragment) is used. With `sparq-fedplan-mpc`,
/// `LiveRouting::holders_to_ask` gives the holders that some live source combination needs.
///
/// The disclosed result is the answer of the query over the triples of the holders that are
/// asked, pattern by pattern. It equals the answer over the merged graphs of all flatmates if
/// each holder that is left out for a pattern has no triple for it that is part of an answer.
/// Nothing here checks that.
///
/// The rows for one pattern are put together and joined once. Joining each source combination
/// alone gives the same answers, but reads a row once for each combination that it is part of.
/// The secure sum and its threshold do not depend on `asked`: every flatmate takes part in them,
/// and so they cost the same.
///
/// Blank nodes get new labels, because those of two holders are never the same node.
///
/// There is no signed variant. The plan that `accept_plan` of `sparq-fedplan-mpc` puts into the
/// signatures names all candidates of a pattern, not the ones that were asked.
///
/// # Errors
///
/// [`MpcError::Protocol`], before a holder discloses anything, if
///
/// - the query is anything but `SELECT` over triple patterns, or a pattern contains a blank node
///   or a triple term;
/// - a pattern lacks the join variable;
/// - a predicate is a variable or [`FEDERATED_PRIVATE_INPUT`], since that would disclose the
///   private inputs; or
/// - `asked` has another length than the query has patterns, or an entry does not name exactly
///   one flatmate.
///
/// Otherwise the errors are those of [`run_federated`].
pub fn run_federated_by_pattern(
    backend: &ShamirBackend,
    flatmates: &[Flatmate<'_>],
    query: &FederatedQuery<'_>,
    asked: &[Vec<HolderId>],
) -> Result<FederatedResponse, MpcError> {
    require_enough_parties(backend, flatmates)?;
    let private_inputs = private_inputs(backend, flatmates)?;
    evaluate(
        backend,
        None,
        flatmates,
        &private_inputs,
        query,
        &ThresholdProtocol::Default,
        Some(asked),
    )
}

/// [`run_federated`] with every sharing, mask and re-sharing taken from `source`.
///
/// With [`crate::coin_toss::CoinTossRandomness`] no trusted dealer takes part: each holder
/// shares its own salary, the parties check that its shares are consistent, and all parties
/// contribute to every mask. This removes the dealer and nothing else. The security tier is
/// that of [`run_federated`]: the comparison relies on parties that follow the protocol, all
/// of them are simulated in one process, and the bound on a salary is checked by its holder.
///
/// Refuses a source for another `(n, t)` than the backend's. A source that cannot share a
/// holder's own input fails with its own error.
pub fn run_federated_through(
    backend: &ShamirBackend,
    source: &mut dyn DistributedRandomness,
    flatmates: &[Flatmate<'_>],
    query: &FederatedQuery<'_>,
) -> Result<FederatedResponse, MpcError> {
    require_enough_parties(backend, flatmates)?;
    let private_inputs = private_inputs(backend, flatmates)?;
    evaluate(
        backend,
        Some(source),
        flatmates,
        &private_inputs,
        query,
        &ThresholdProtocol::Default,
        None,
    )
}

/// A non-empty federation in which every flatmate can be a compute party, and enough
/// parties for the sharing to hide something: with two, `t = 0` and every share equals the
/// secret.
fn require_enough_parties(
    backend: &ShamirBackend,
    flatmates: &[Flatmate<'_>],
) -> Result<(), MpcError> {
    if flatmates.is_empty() {
        return Err(MpcError::Protocol(
            "run_federated: the four-flatmates federation needs at least one holder".into(),
        ));
    }
    if backend.parties() < flatmates.len() {
        return Err(MpcError::Protocol(format!(
            "run_federated: backend has {} compute parties but the federation has {} flatmates; \
             each flatmate is a compute party, so there must be at least that many",
            backend.parties(),
            flatmates.len()
        )));
    }
    if backend.threshold() == 0 {
        return Err(MpcError::Protocol(
            "run_federated: two compute parties cannot keep an input secret from each other; \
             add a third, which needs no input of its own"
                .into(),
        ));
    }
    Ok(())
}

/// Each holder's private input, evaluated locally over its own graph. Wiped on drop.
fn private_inputs(
    backend: &ShamirBackend,
    flatmates: &[Flatmate<'_>],
) -> Result<Zeroizing<Vec<u64>>, MpcError> {
    let mut inputs = Zeroizing::new(Vec::with_capacity(flatmates.len()));
    for fm in flatmates {
        inputs.push(backend.private_input_value(&fm.holder)?);
    }
    Ok(inputs)
}

/// The rows that each flatmate discloses with its own fragment, joined.
fn join_own_fragments(
    flatmates: &[Flatmate<'_>],
    join_plan: &JoinPlan,
) -> Result<PartialResult, MpcError> {
    let mut partials: Vec<PartialResult> = Vec::with_capacity(flatmates.len());
    for (index, fm) in flatmates.iter().enumerate() {
        partials.push(disclose(fm, index, fm.disclosed_fragment)?);
    }
    DisclosedKeyJoin::new().join(&partials, join_plan)
}

/// The rows that the holders in `asked` disclose for each pattern of the query, joined and
/// projected. See [`run_federated_by_pattern`].
fn join_by_pattern(
    flatmates: &[Flatmate<'_>],
    query: &FederatedQuery<'_>,
    asked: &[Vec<HolderId>],
    join_plan: &JoinPlan,
) -> Result<PartialResult, MpcError> {
    let (patterns, projected) = patterns_of(query)?;
    if patterns.len() != asked.len() {
        return Err(MpcError::Protocol(format!(
            "the query has {} triple patterns, but holders are named for {}",
            patterns.len(),
            asked.len()
        )));
    }
    // Every name is resolved before the first holder evaluates anything.
    let asked = asked
        .iter()
        .map(|holders| {
            holders
                .iter()
                .map(|holder| the_one_flatmate(flatmates, holder))
                .collect::<Result<Vec<usize>, _>>()
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut partials = Vec::with_capacity(patterns.len());
    for (pattern, holders) in patterns.iter().zip(asked) {
        let vars = variables_of(pattern);
        let names: Vec<String> = vars.iter().map(Variable::to_string).collect();
        let fragment = format!("SELECT {} WHERE {{ {pattern} }}", names.join(" "));
        // All variables are projected, so a row stands for one triple. Two holders can have the
        // same triple, and the merged graph has it once.
        let mut rows = HashSet::new();
        for index in holders {
            rows.extend(disclose(&flatmates[index], index, &fragment)?.rows);
        }
        partials.push(PartialResult {
            holder: federation_holder_id(),
            vars,
            rows: rows.into_iter().collect(),
        });
    }
    let joined = DisclosedKeyJoin::new().join(&partials, join_plan)?;

    let columns: Vec<Option<usize>> = projected
        .iter()
        .map(|variable| joined.vars.iter().position(|v| v == variable))
        .collect();
    let mut rows: Vec<Vec<Option<Term>>> = joined
        .rows
        .iter()
        .map(|row| columns.iter().map(|&c| row[c?].clone()).collect())
        .collect();
    canonicalize_rows(&mut rows);
    Ok(PartialResult {
        holder: joined.holder,
        vars: projected,
        rows,
    })
}

/// The triple patterns of the query in the order of the text, and the projected variables.
fn patterns_of(
    query: &FederatedQuery<'_>,
) -> Result<(Vec<TriplePattern>, Vec<Variable>), MpcError> {
    let refuse = |what: &str| Err(MpcError::Protocol(what.into()));
    let parsed = SparqlParser::new()
        .parse_query(query.federated_query)
        .map_err(|e| MpcError::Protocol(format!("the query is not valid: {e}")))?;
    let Query::Select {
        dataset: None,
        pattern: GraphPattern::Project { inner, variables },
        ..
    } = parsed
    else {
        return refuse("the query is not a plain SELECT query on the whole dataset");
    };
    let GraphPattern::Bgp { patterns } = *inner else {
        return refuse("the query has something else than triple patterns in it");
    };
    for pattern in &patterns {
        if [&pattern.subject, &pattern.object]
            .iter()
            .any(|term| matches!(term, TermPattern::BlankNode(_) | TermPattern::Triple(_)))
        {
            return refuse("a triple pattern contains a blank node or a triple term");
        }
        match &pattern.predicate {
            NamedNodePattern::NamedNode(p) if p.as_str() != FEDERATED_PRIVATE_INPUT => {}
            _ => return refuse("a triple pattern would disclose the private inputs"),
        }
        if !variables_of(pattern).contains(&query.join_var) {
            return refuse("a triple pattern does not contain the join variable");
        }
    }
    Ok((patterns, variables))
}

/// The variables in the subject and the object of a pattern, each once.
fn variables_of(pattern: &TriplePattern) -> Vec<Variable> {
    let mut variables = Vec::with_capacity(2);
    for term in [&pattern.subject, &pattern.object] {
        if let TermPattern::Variable(v) = term {
            if !variables.contains(v) {
                variables.push(v.clone());
            }
        }
    }
    variables
}

/// The index of the flatmate with this id.
fn the_one_flatmate(flatmates: &[Flatmate<'_>], holder: &HolderId) -> Result<usize, MpcError> {
    let mut found = flatmates
        .iter()
        .enumerate()
        .filter(|(_, fm)| fm.holder.id() == holder)
        .map(|(index, _)| index);
    match (found.next(), found.next()) {
        (Some(index), None) => Ok(index),
        _ => Err(MpcError::Protocol(format!(
            "{holder} is not the name of exactly one flatmate"
        ))),
    }
}

/// The rows of `fragment` over the graph of flatmate `index`, with blank node labels that no
/// other flatmate's rows have. Without this, `_:b` of one holder would join with `_:b` of another.
fn disclose(
    flatmate: &Flatmate<'_>,
    index: usize,
    fragment: &str,
) -> Result<PartialResult, MpcError> {
    fn own_blank(node: &BlankNode, index: usize) -> BlankNode {
        BlankNode::new_unchecked(format!("h{index}_{}", node.as_str()))
    }
    fn own(term: Term, index: usize) -> Term {
        match term {
            Term::BlankNode(node) => own_blank(&node, index).into(),
            Term::Triple(triple) => {
                let subject = match triple.subject {
                    NamedOrBlankNode::BlankNode(node) => own_blank(&node, index).into(),
                    subject => subject,
                };
                Triple::new(subject, triple.predicate, own(triple.object, index)).into()
            }
            term => term,
        }
    }
    let mut partial = flatmate.holder.evaluate_local(fragment)?;
    for slot in partial.rows.iter_mut().flatten() {
        *slot = slot.take().map(|term| own(term, index));
    }
    Ok(partial)
}

/// Steps 1 to 6 of [`run_federated`], for private inputs that are already evaluated. Without
/// a `source`, each holder's input and the comparison have a fresh dealer of their own. With
/// `asked`, the holders disclose what [`run_federated_by_pattern`] says.
fn evaluate(
    backend: &ShamirBackend,
    mut source: Option<&mut dyn DistributedRandomness>,
    flatmates: &[Flatmate<'_>],
    private_inputs: &[u64],
    query: &FederatedQuery<'_>,
    threshold_protocol: &ThresholdProtocol,
    asked: Option<&[Vec<HolderId>]>,
) -> Result<FederatedResponse, MpcError> {
    // === Steps 1–3 (DISCLOSED operator): each holder evaluates its membership ===
    // fragment LOCALLY over its OWN graph and discloses only the projected rows
    // (the global-IRI key + membership columns). Raw graphs never leave (§4.2).
    // Then fold the disclosed-key join over the global IRI — crypto-free, OUTSIDE
    // the cryptographic core (convention #4). This is the `Disclosed` half of the
    // per-operator routing (RQ2a).
    let join_plan = JoinPlan {
        join_var: query.join_var.clone(),
        key_disclosed: true,
    };
    let disclosed_result = match asked {
        None => join_own_fragments(flatmates, &join_plan)?,
        Some(asked) => join_by_pattern(flatmates, query, asked, &join_plan)?,
    };

    // === Steps 2 + 4 (HIDDEN operator): the PRIVATE salaries enter the MPC. ===
    // Each holder secret-shares its private salary through a dealer of its own; the
    // cumulative sum is the free local share-addition (run_secure, 0 rounds); the
    // £100k verdict opens ONLY the bit (secure-threshold, sq-rrz4) — the exact sum
    // is never reconstructed across the boundary. This is the `Hidden` half.
    let mut salary_shares = Vec::with_capacity(flatmates.len());
    for &salary in private_inputs {
        // One private integer per holder (its salary), shared across the parties.
        let salary = [Fp::new(salary)];
        salary_shares.extend(match &mut source {
            Some(source) => backend.share_values_through(&mut **source, &salary)?,
            None => backend.share_values_through(&mut backend.dealer(), &salary)?,
        });
    }
    let summed = backend.run_secure(&salary_shares)?;
    // run_secure returns exactly one result sharing (the cumulative sum).
    let sum_sharing = summed.first().ok_or_else(|| {
        MpcError::Protocol("run_federated: run_secure returned no result sharing".into())
    })?;
    let verdict_partial = match source {
        Some(source) => crate::compare::disclose_threshold_verdict_through(
            source,
            backend,
            sum_sharing,
            query.threshold,
        )?,
        None => wan::disclose_threshold_verdict_with(
            backend,
            sum_sharing,
            query.threshold,
            threshold_protocol,
        )?,
    };
    let over_threshold = verdict_from_partial(&verdict_partial)?;

    // === Step 5 (reconstruct): the disclosed result + the verdict bit are the ===
    // federated answer. (Already in `disclosed_result` / `over_threshold`.)

    // === The explicit per-operator routing (RQ2a, §4.3 step 3). ===
    let routing = federated_routing(query.threshold);

    // === Step 6 (ProofStatement): assemble the REAL statement structure. ===
    // Its `disclosed_result` is the real disclosed join result (the correctness
    // anchor — byte-equal to the union-store eval, asserted by the acceptance
    // test). The proof itself stays the honest NotYetImplemented stub: this glue
    // is crypto-free + fork-invariant to Q1/Q2, so we do NOT fake a proof — we
    // only assemble the public-statement shape the proof will eventually bind.
    // The disclosed key-set is a SET `K` (convention #3): caller order
    // and multiplicity must NOT matter, because it is later bound into the proof's
    // public-inputs digest — two runs over the same logical key-set must produce the
    // SAME statement. Collect, then canonicalise (sort + dedup) into a deterministic
    // order so the assembled ProofStatement is reproducible.
    let mut disclosed_key_set: Vec<String> =
        flatmates.iter().map(|fm| fm.issuer_key.clone()).collect();
    disclosed_key_set.sort_unstable();
    disclosed_key_set.dedup();

    let statement = ProofStatement {
        query: query.federated_query.to_string(),
        disclosed_key_set,
        // The verifier injects its OWN fresh challenge N at verification (#4
        // freshness binding); a prover-side placeholder here is only the
        // statement shape, exactly as documented on `ProofStatement::challenge`.
        challenge: Vec::new(),
        disclosed_result: disclosed_result.clone(),
    };

    Ok(FederatedResponse {
        disclosed_result,
        over_threshold,
        verdict_partial,
        routing,
        statement,
    })
}

/// A [`FederatedResponse`] with the signatures that bind it to every holder's input.
pub struct SignedFederatedResponse {
    /// The response. Its statement carries the verifier's challenge.
    pub response: FederatedResponse,
    /// The signed input commitments and the holders' signatures over the outcome.
    pub outcome: SignedOutcome,
    /// Each holder's private opening, in the order of the flatmates. **These are the
    /// inputs.** A real holder keeps its own; they are together here only because one
    /// process simulates all parties.
    pub openings: Vec<InputOpening>,
}

/// The terms of a signed run: the challenge, the query text with its threshold, its join
/// variable and its [public parameters](FederatedQuery::public_parameters), and the roster of
/// holders. The verifier builds them from its own values.
///
/// The terms do not name the private property that is summed. This pipeline always sums the same
/// one; a pipeline that lets the caller choose has to add it to the query digest.
pub fn signed_run_terms(
    query: &FederatedQuery<'_>,
    challenge: VerifierChallenge,
    roster: Vec<(HolderId, HolderPublicKey)>,
) -> Result<RunTerms, MpcError> {
    Ok(RunTerms::new(challenge, run_query_digest(query), roster)?)
}

/// The query digest with everything in the query that decides the answer, and then the
/// caller's public parameters. The first two are always there, so a caller's parameter cannot
/// be taken for one of them.
fn run_query_digest(query: &FederatedQuery<'_>) -> crate::FieldWord {
    let threshold = query.threshold.to_be_bytes();
    let mut parameters: Vec<&[u8]> = vec![&threshold, query.join_var.as_str().as_bytes()];
    parameters.extend(query.public_parameters);
    query_digest(query.federated_query, &parameters)
}

/// [`run_federated`] with signed input commitments ([`crate::signed_outcome`]).
///
/// Each holder commits to its private input and signs the commitment, and accepts the set of
/// all commitments before anything is shared. The same value is then secret-shared, and every
/// holder signs the outcome over the set that it accepted.
/// `keys` holds one signing key per flatmate, in the same order.
///
/// The signatures are evidence for an audit, not a proof: see the module docs of
/// [`crate::signed_outcome`] for what they do not show.
pub fn run_federated_signed(
    backend: &ShamirBackend,
    flatmates: &[Flatmate<'_>],
    query: &FederatedQuery<'_>,
    challenge: VerifierChallenge,
    keys: &[HolderSigningKey],
) -> Result<SignedFederatedResponse, MpcError> {
    require_enough_parties(backend, flatmates)?;
    if keys.len() != flatmates.len() {
        return Err(MpcError::Protocol(format!(
            "run_federated_signed: {} signing keys for {} flatmates",
            keys.len(),
            flatmates.len()
        )));
    }
    let holders = || flatmates.iter().map(|fm| fm.holder.id());
    let roster = holders()
        .zip(keys)
        .map(|(holder, key)| (holder.clone(), key.public_key()))
        .collect();
    let terms = signed_run_terms(query, challenge, roster)?;

    let private_inputs = private_inputs(backend, flatmates)?;
    let (commitments, openings): (Vec<_>, Vec<_>) = holders()
        .zip(keys)
        .zip(private_inputs.iter())
        .map(|((holder, key), &input)| commit_inputs(&terms, holder, key, &[input]))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .unzip();
    let accepted = openings
        .iter()
        .zip(keys)
        .map(|(opening, key)| accept_commitments(&terms, &commitments, opening, key))
        .collect::<Result<Vec<_>, _>>()?;

    let mut response = evaluate(
        backend,
        None,
        flatmates,
        &private_inputs,
        query,
        &ThresholdProtocol::Default,
        None,
    )?;
    response.statement.challenge = challenge.as_word().as_be_bytes().to_vec();

    let statement = response_digest(&response, &terms);
    let signatures = accepted
        .into_iter()
        .map(|accepted| accepted.sign_outcome(&statement))
        .collect::<Result<_, _>>()?;
    Ok(SignedFederatedResponse {
        response,
        outcome: SignedOutcome {
            commitments,
            signatures,
        },
        openings,
    })
}

/// The statement digest of a response under `terms`. The disclosed result is the join
/// result followed by the verdict.
fn response_digest(response: &FederatedResponse, terms: &RunTerms) -> crate::FieldWord {
    statement_digest(
        terms.challenge(),
        terms.query(),
        &response.statement.disclosed_key_set,
        &result_digest(&[&response.disclosed_result, &response.verdict_partial]),
    )
}

/// Check, as the verifier, that every holder on the roster signed this response.
///
/// Build `terms` with [`signed_run_terms`] from your own query, challenge and roster. The
/// challenge is spent in `seen` before anything else, so a second call with it fails even
/// if the first one failed too. A response to another challenge is
/// [`BindingError::ChallengeMismatch`](crate::BindingError::ChallengeMismatch). Fields of the
/// response that repeat a signed value must agree with it, and both results must name the
/// federation as their holder. The routing is not signed, and the key-set is signed as a set,
/// so not its order or repetitions. Whether you trust that key-set is a separate check.
pub fn verify_signed_response(
    response: &FederatedResponse,
    outcome: &SignedOutcome,
    query: &FederatedQuery<'_>,
    terms: &RunTerms,
    seen: &mut dyn SeenChallenges,
) -> Result<(), MpcError> {
    seen.burn(terms.challenge())?;
    require_consistent(response, query, terms)?;
    Ok(outcome.verify(terms, &response_digest(response, terms))?)
}

/// Check, as an auditor who may see the private inputs, that the verdict is the one the
/// committed inputs give.
///
/// Every holder must hand over its opening, with exactly one value that a run could have
/// shared. A wrong verdict is refused, and that means that some party shared another input than
/// it committed to, or deviated in the computation; the check cannot say who. It does not
/// re-evaluate the disclosed join and does not spend the challenge.
///
/// A run refuses an input above `(p − 1) / n` for `n` parties. The terms do not fix `n`, so this
/// check uses the number of holders instead, and a run with more parties has a lower limit.
pub fn audit_signed_response(
    response: &FederatedResponse,
    outcome: &SignedOutcome,
    query: &FederatedQuery<'_>,
    terms: &RunTerms,
    openings: &[InputOpening],
) -> Result<(), MpcError> {
    require_consistent(response, query, terms)?;
    let inputs = outcome.open_inputs(terms, &response_digest(response, terms), openings)?;
    let max = (crate::field::P - 1) / inputs.len().max(1) as u64;
    let mut total = 0u128;
    for (_, values) in &inputs {
        let [value] = values.as_slice() else {
            return Err(MpcError::Protocol(
                "audit: a holder must have committed to exactly one value".into(),
            ));
        };
        if *value > max {
            return Err(MpcError::Protocol(
                "audit: a committed input is larger than any run accepts".into(),
            ));
        }
        total += u128::from(*value);
    }
    if (total > u128::from(query.threshold)) != response.over_threshold {
        return Err(MpcError::Protocol(
            "audit: the verdict is not the one the committed inputs give".into(),
        ));
    }
    Ok(())
}

/// The parts of a response that repeat a signed value agree with it, and `terms` is about
/// this query.
fn require_consistent(
    response: &FederatedResponse,
    query: &FederatedQuery<'_>,
    terms: &RunTerms,
) -> Result<(), MpcError> {
    let statement = &response.statement;
    if statement.challenge != terms.challenge().as_word().as_be_bytes() {
        return Err(crate::BindingError::ChallengeMismatch.into());
    }
    let federation = federation_holder_id();
    let consistent = *terms.query() == run_query_digest(query)
        && statement.query == query.federated_query
        && response.disclosed_result.holder == federation
        && response.verdict_partial.holder == federation
        && statement.disclosed_result == response.disclosed_result
        && verdict_from_partial(&response.verdict_partial)? == response.over_threshold;
    if consistent {
        Ok(())
    } else {
        Err(MpcError::Protocol(
            "signed response: a field does not match the signed statement or the terms".into(),
        ))
    }
}

/// Read the boolean verdict out of the one-cell `?over_threshold` partial
/// produced by [`crate::compare::disclose_threshold_verdict`]. Anything other than the
/// expected single boolean literal is a protocol error (we never guess a verdict).
fn verdict_from_partial(p: &PartialResult) -> Result<bool, MpcError> {
    p.check_shape()?;
    if p.rows.len() != 1 || p.rows[0].len() != 1 {
        return Err(MpcError::Protocol(format!(
            "verdict partial must be exactly one row / one column, got {} row(s)",
            p.rows.len()
        )));
    }
    match &p.rows[0][0] {
        Some(oxrdf::Term::Literal(l)) => match l.value() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(MpcError::Protocol(
                // The lexical form is the holder's own datum; "not boolean" is
                // the whole diagnosis.
                "verdict partial carried a literal that is not `true` or `false`".to_string(),
            )),
        },
        other => Err(MpcError::Protocol(format!(
            "verdict partial must carry a boolean literal, got {}",
            crate::partial::term_slot_kind(other.as_ref())
        ))),
    }
}

/// The synthetic federation holder id the disclosed result is attributed to (it
/// is no single holder's data — it is the disclosed cross-holder result). Mirrors
/// [`DisclosedKeyJoin`]'s attribution; exposed so callers can assert it.
pub fn federation_holder_id() -> HolderId {
    HolderId::new("federation")
}

#[cfg(test)]
mod tests {
    //! sq-6y92 acceptance suite — the four-flatmates worked example end-to-end.
    //! The load-bearing tests are exactly the bead's acceptance bar:
    //! - (a) `four_flatmates_*` produce the federated disclosed result;
    //! - (b) the £100k verdict equals `(plaintext cumulative salary > 100_000)`
    //!   while the exact sum is NEVER reconstructed (asserted structurally on the
    //!   verdict partial);
    //! - (c) the assembled `ProofStatement.disclosed_result` is byte-equal
    //!   (`PartialResult: PartialEq`) to a plaintext union-store evaluation of the
    //!   SAME federated query.
    //!
    //! Differential-vs-union-store throughout.
    use super::*;
    use crate::backend::SecurityDescriptor;
    use sparq_core::Graph;
    use sparq_engine::query as engine_query;

    const PFX: &str = "@prefix ex: <http://ex/> . \
                       @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

    /// Each flatmate discloses a DISTINCT public fact about the shared flat,
    /// projecting the global-IRI key `?flat` plus a holder-specific column — so
    /// the four partials share ONLY the key and the disclosed-key join combines
    /// them into one row (the multi-pattern BGP over the union store), exactly the
    /// [`DisclosedKeyJoin`] shape (NOT a same-schema union). Per §4.3 step 1,
    /// holders may run DIFFERENT fragments over their own data. The four disclosed
    /// predicates: `ex:rent`, `ex:city`, `ex:landlord`, `ex:postcode`.
    const FRAGMENTS: [&str; 4] = [
        "PREFIX ex: <http://ex/> SELECT ?flat ?rent     WHERE { ?flat ex:rent ?rent }",
        "PREFIX ex: <http://ex/> SELECT ?flat ?city     WHERE { ?flat ex:city ?city }",
        "PREFIX ex: <http://ex/> SELECT ?flat ?landlord WHERE { ?flat ex:landlord ?landlord }",
        "PREFIX ex: <http://ex/> SELECT ?flat ?postcode WHERE { ?flat ex:postcode ?postcode }",
    ];

    /// The full federated query the disclosed result must match when evaluated
    /// over the UNION of all flatmates' graphs (the differential anchor): the
    /// 4-pattern BGP joined on the global IRI `?flat`.
    const FEDERATED_QUERY: &str = "PREFIX ex: <http://ex/> \
        SELECT ?flat ?rent ?city ?landlord ?postcode WHERE { \
            ?flat ex:rent ?rent . ?flat ex:city ?city . \
            ?flat ex:landlord ?landlord . ?flat ex:postcode ?postcode }";

    /// The disclosed turtle doc for flatmate `i` (its ONE public flat attribute).
    /// The disclosed facts live on `ex:flat`; the PRIVATE salary lives on the
    /// SEPARATE `ex:resident`/`ex:salary` subject (the hidden operand,
    /// secret-shared via the fixed `SELECT ?salary WHERE { ?p ex:salary ?salary }`
    /// fragment `share_private_input` uses — never disclosed).
    fn disclosed_doc(i: usize) -> &'static str {
        [
            "ex:flat ex:rent \"1200\" .",
            "ex:flat ex:city \"Leeds\" .",
            "ex:flat ex:landlord \"Acme Lettings\" .",
            "ex:flat ex:postcode \"LS1\" .",
        ][i]
    }

    /// Build one flatmate's wallet: its DISTINCT disclosed public attribute of the
    /// shared `ex:flat` (the disclosed-key-join operand on the global IRI `?flat`)
    /// + a PRIVATE salary on the SEPARATE `ex:resident`/`ex:salary` subject.
    fn flatmate(i: usize, member: &str, salary: u64, issuer_key: &str) -> Flatmate<'static> {
        let doc = format!(
            "{PFX} {} ex:resident ex:salary \"{salary}\"^^xsd:integer .",
            disclosed_doc(i)
        );
        Flatmate {
            holder: Holder::from_rdf(member, &doc, "turtle").expect("flatmate wallet parses"),
            disclosed_fragment: FRAGMENTS[i],
            issuer_key: issuer_key.to_string(),
        }
    }

    /// The plaintext union-store evaluation from the raw turtle docs (one per
    /// flatmate). Returns a federation-attributed [`PartialResult`] in the SAME
    /// canonical row order the disclosed-key join emits, so the two are directly
    /// `PartialEq`-comparable.
    fn union_store_eval_from_docs(docs: &[String], q: &str) -> PartialResult {
        let mut combined = String::from(PFX);
        for d in docs {
            combined.push_str(d);
            combined.push('\n');
        }
        let g = Graph::load_str(&combined, "turtle").expect("union graph parses");
        let r = engine_query(&g, q).expect("union query ok");
        // Canonicalise to the SAME order the join uses (by {:?} term render) so a
        // byte-equal PartialResult comparison is order-independent.
        let mut rows = r.rows;
        rows.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
        PartialResult {
            holder: HolderId::new("federation"),
            vars: r.vars,
            rows,
        }
    }

    /// The four flatmates' raw DISCLOSED docs (for the union store), built to match
    /// the `flatmate(..)` wallets' disclosed facts exactly. The PRIVATE salaries are
    /// NOT here — the disclosed result is over the public flat attributes only.
    fn four_docs() -> Vec<String> {
        (0..4).map(|i| disclosed_doc(i).to_string()).collect()
    }

    fn four_flatmates(salaries: [u64; 4]) -> Vec<Flatmate<'static>> {
        let members = ["alice", "bob", "carol", "dave"];
        let keys = [
            "did:example:hr-acme#k1",
            "did:example:hr-globex#k1",
            "did:example:hr-initech#k1",
            "did:example:hr-umbrella#k1",
        ];
        (0..4)
            .map(|i| flatmate(i, members[i], salaries[i], keys[i]))
            .collect()
    }

    fn fed_query(threshold: u64) -> FederatedQuery<'static> {
        FederatedQuery {
            join_var: Variable::new_unchecked("flat"),
            federated_query: FEDERATED_QUERY,
            threshold,
            public_parameters: &[],
        }
    }

    /// Salaries whose true sum reaches `p` are refused. Without the input bound they wrap
    /// to a small field element, pass the range proof and give the verdict `false`.
    #[test]
    fn salaries_whose_sum_would_wrap_are_refused() {
        let backend = ShamirBackend::new_seeded(4, 0x6792).unwrap();
        for salaries in [[1u64 << 59; 4], [crate::field::P + 5, 1, 1, 1]] {
            let err = match run_federated(&backend, &four_flatmates(salaries), &fed_query(100_000))
            {
                Ok(resp) => panic!("wrong verdict {} for {salaries:?}", resp.over_threshold),
                Err(e) => e,
            };
            assert!(
                matches!(&err, MpcError::Protocol(m) if m.contains("private input exceeds")),
                "{err:?}"
            );
        }
    }

    /// THE headline acceptance test (the bead's bar, all three clauses):
    /// (a) the federated disclosed result is produced; (b) the £100k verdict
    /// matches `(plaintext cumulative salary > 100_000)` with the exact sum NEVER
    /// reconstructed; (c) the assembled `ProofStatement.disclosed_result` is
    /// byte-equal to the plaintext union-store evaluation.
    #[test]
    fn four_flatmates_over_100k_full_pipeline() {
        let salaries = [30_000u64, 28_000, 26_000, 24_000]; // 108_000 > 100k
        let plaintext_sum: u64 = salaries.iter().sum();
        assert!(plaintext_sum > 100_000);

        let flatmates = four_flatmates(salaries);
        // n = 4 compute parties (one per flatmate); honest-majority t = 1.
        let backend = ShamirBackend::new_seeded(4, 0x6792).unwrap();
        let q = fed_query(100_000);
        let resp = run_federated(&backend, &flatmates, &q).unwrap();

        // (a) The federated disclosed result is produced & federation-attributed.
        // The four holders share only the global IRI ?flat, so the disclosed-key
        // join combines their four distinct flat attributes into ONE row.
        assert_eq!(resp.disclosed_result.holder, federation_holder_id());
        assert_eq!(
            resp.disclosed_result.rows.len(),
            1,
            "the four distinct flat attributes join on ?flat into one combined row"
        );

        // (b) The verdict equals the plaintext (sum > 100k) ...
        assert!(resp.over_threshold, "108k > 100k ⇒ true");
        assert_eq!(resp.over_threshold, plaintext_sum > 100_000);
        // ... and the EXACT SUM is never reconstructed into the output: the verdict
        // partial carries a boolean alone, and the integer total never appears.
        let rendered = format!("{:?}", resp.verdict_partial.rows);
        assert!(rendered.contains("true"));
        assert!(
            !rendered.contains(&plaintext_sum.to_string()),
            "the exact cumulative salary {plaintext_sum} must NOT appear in the disclosed output"
        );
        // The disclosed RESULT (membership) carries no salary integer either.
        let disclosed_rendered = format!("{:?}", resp.disclosed_result.rows);
        for s in salaries {
            assert!(
                !disclosed_rendered.contains(&s.to_string()),
                "individual salary {s} must NOT leak into the disclosed membership result"
            );
        }

        // (c) The assembled ProofStatement.disclosed_result is BYTE-EQUAL (PartialEq)
        // to a plaintext union-store evaluation of the SAME federated query.
        let expected = union_store_eval_from_docs(&four_docs(), FEDERATED_QUERY);
        assert_eq!(
            resp.statement.disclosed_result, expected,
            "ProofStatement.disclosed_result must equal the plaintext union-store eval"
        );
        // The disclosed_result in the response is the same one in the statement.
        assert_eq!(resp.statement.disclosed_result, resp.disclosed_result);

        // The statement binds the federated query text + the issuer key-set K.
        assert_eq!(resp.statement.query, FEDERATED_QUERY);
        assert_eq!(resp.statement.disclosed_key_set.len(), 4);
        assert!(resp
            .statement
            .disclosed_key_set
            .contains(&"did:example:hr-acme#k1".to_string()));
    }

    /// The below-threshold case: cumulative salary < £100k ⇒ verdict false, and
    /// the disclosed result still matches the union-store eval.
    #[test]
    fn four_flatmates_under_100k_verdict_false() {
        let salaries = [10_000u64, 9_000, 8_000, 7_000]; // 34_000 < 100k
        let plaintext_sum: u64 = salaries.iter().sum();
        assert!(plaintext_sum < 100_000);

        let flatmates = four_flatmates(salaries);
        let backend = ShamirBackend::new_seeded(4, 0xBEEF).unwrap();
        let resp = run_federated(&backend, &flatmates, &fed_query(100_000)).unwrap();

        assert!(!resp.over_threshold, "34k < 100k ⇒ false");
        assert_eq!(resp.over_threshold, plaintext_sum > 100_000);

        let expected = union_store_eval_from_docs(&four_docs(), FEDERATED_QUERY);
        assert_eq!(resp.statement.disclosed_result, expected);
    }

    /// Boundary: cumulative salary EXACTLY equals the threshold ⇒ NOT strictly
    /// greater ⇒ verdict false. Pins the strict-`>` semantics end-to-end.
    #[test]
    fn four_flatmates_exactly_at_threshold_is_false() {
        let salaries = [25_000u64, 25_000, 25_000, 25_000]; // exactly 100_000
        let plaintext_sum: u64 = salaries.iter().sum();
        assert_eq!(plaintext_sum, 100_000);

        let flatmates = four_flatmates(salaries);
        // Three compute parties cannot include four flatmates.
        let backend = ShamirBackend::new(3).unwrap(); // production CSPRNG
        let err = run_federated(&backend, &flatmates, &fed_query(100_000)).unwrap_err();
        assert!(matches!(err, MpcError::Protocol(m) if m.contains("at least that many")));

        // With one party each it is the strict-> false verdict.
        let backend = ShamirBackend::new_seeded(4, 1).unwrap();
        let resp = run_federated(&backend, &flatmates, &fed_query(100_000)).unwrap();
        assert!(
            !resp.over_threshold,
            "100k is NOT strictly greater than 100k ⇒ false"
        );
    }

    #[test]
    fn a_run_sums_the_named_private_input() {
        let backend = ShamirBackend::new_seeded(3, 0x7380).unwrap();
        let data = format!("<http://ex/me> <{FEDERATED_PRIVATE_INPUT}> 41 ; <http://ex/bonus> 7 .");
        let holder = Holder::from_rdf("alice", &data, "turtle").unwrap();
        assert_eq!(backend.private_input_value(&holder).unwrap(), 41);
    }

    /// The low-round families need a dealer that knows the masks, so only an explicit choice may
    /// select them.
    #[test]
    fn the_default_runs_do_not_use_a_low_round_protocol() {
        use crate::low_round::sessions;
        use crate::ComparisonFamily;
        let backend = ShamirBackend::new_seeded(4, 0xC402).unwrap();
        let (flatmates, query) = (four_flatmates([1, 2, 3, 4]), fed_query(9));
        sessions::take();
        run_federated(&backend, &flatmates, &query).unwrap();
        signed_run([1, 2, 3, 4], 1);
        assert_eq!(sessions::take(), 0);
        let chosen = ThresholdProtocol::Family(ComparisonFamily::ConstantRound);
        run_federated_with(&backend, &flatmates, &query, &chosen).unwrap();
        assert_eq!(sessions::take(), 1);
    }

    #[test]
    fn the_threshold_protocol_is_the_callers_choice() {
        use crate::ComparisonFamily;
        let backend = ShamirBackend::new_seeded(4, 0xC401).unwrap();
        let protocols = ComparisonFamily::ALL
            .map(ThresholdProtocol::Family)
            .into_iter()
            .chain([
                ThresholdProtocol::Default,
                ThresholdProtocol::ForNetwork(crate::NetemProfile::wan()),
            ]);
        for protocol in protocols {
            let run = |salaries| {
                run_federated_with(
                    &backend,
                    &four_flatmates(salaries),
                    &fed_query(100_000),
                    &protocol,
                )
            };
            assert!(run([30_000, 28_000, 26_000, 24_000]).unwrap().verdict());
            assert!(!run([25_000; 4]).unwrap().verdict());
            // This sum is above 2^60, and each protocol says so in its own words.
            let largest = crate::field::P / 4;
            let refusal = run([largest, largest, largest, 0]).unwrap_err().to_string();
            let default = matches!(
                protocol,
                ThresholdProtocol::Default
                    | ThresholdProtocol::Family(ComparisonFamily::BitDecomposition)
            );
            assert_eq!(
                refusal.contains("(Rabbit)"),
                default,
                "{protocol:?}: {refusal}"
            );
        }
    }

    /// Three holders of the same two predicates. `?flat` is what the patterns join on.
    fn landlords(docs: [&str; 3]) -> Vec<Flatmate<'static>> {
        ["alice", "bob", "carol"]
            .into_iter()
            .zip(docs)
            .zip([10_000, 20_000, 30_000])
            .map(|((name, doc), salary)| {
                let doc = format!("{PFX} {doc} ex:{name} ex:salary {salary} .");
                Flatmate {
                    holder: Holder::from_rdf(name, &doc, "turtle").unwrap(),
                    disclosed_fragment: "not used",
                    issuer_key: name.into(),
                }
            })
            .collect()
    }

    const LANDLORD_DOCS: [&str; 3] = [
        "ex:f1 ex:rent 700 ; ex:city \"Leeds\" . ex:f2 ex:rent 800 . ex:f4 ex:rent 5 .",
        "ex:f2 ex:city \"York\" , \"Hull\" . ex:f1 ex:rent 700 , 750 .",
        "ex:f3 ex:rent 900 ; ex:city \"Bath\" . ex:f1 ex:city \"Leeds\" .",
    ];

    /// The names of the holders to ask, a word for each pattern: `"ab c"`.
    fn ask(words: &str) -> Vec<Vec<HolderId>> {
        let name = |c| match c {
            'a' => "alice",
            'b' => "bob",
            'c' => "carol",
            _ => "nobody",
        };
        words
            .split(' ')
            .map(|word| word.chars().map(|c| HolderId::new(name(c))).collect())
            .collect()
    }

    fn by_pattern(
        flatmates: &[Flatmate<'_>],
        text: &str,
        asked: &str,
    ) -> Result<FederatedResponse, MpcError> {
        let query = FederatedQuery {
            federated_query: text,
            ..fed_query(50_000)
        };
        let backend = ShamirBackend::new_seeded(3, 0x4257).unwrap();
        run_federated_by_pattern(&backend, flatmates, &query, &ask(asked))
    }

    /// Several holders answer each pattern, two of them with the same triple. The answer is that
    /// of the merged graphs, with its duplicates if the query leaves out a variable.
    #[test]
    fn several_flatmates_can_answer_one_pattern() {
        let docs = LANDLORD_DOCS.map(String::from);
        let flatmates = landlords(LANDLORD_DOCS);
        for (projection, rows) in [
            ("?flat ?rent ?city", 5),
            ("?city ?flat ?none", 5),
            ("?flat", 5),
            ("*", 5),
        ] {
            let text = format!(
                "PREFIX ex: <http://ex/> SELECT {projection} \
                 WHERE {{ ?flat ex:rent ?rent ; ex:city ?city }}"
            );
            let response = by_pattern(&flatmates, &text, "abc abc").unwrap();
            assert_eq!(response.disclosed_result.rows.len(), rows, "{projection}");
            assert_eq!(
                response.disclosed_result,
                union_store_eval_from_docs(&docs, &text)
            );
            assert_eq!(
                response.statement.disclosed_result,
                response.disclosed_result
            );
            assert_eq!(response.statement.query, text);
            assert!(response.over_threshold);
        }
    }

    /// Each list belongs to the pattern at its place, and nobody else is asked. The sum still
    /// covers every flatmate.
    #[test]
    fn only_the_named_flatmates_are_asked() {
        let flatmates = landlords(LANDLORD_DOCS);
        let text = "PREFIX ex: <http://ex/> \
                    SELECT ?flat ?rent ?city WHERE { ?flat ex:rent ?rent . ?flat ex:city ?city }";
        for (asked, rows) in [
            ("abc abc", 5),
            ("ab bc", 4),  // without Bath, and Leeds comes from carol
            ("bc a", 2),   // both rents of f1, from bob
            ("a bc", 3),   // f1 with one rent, f2 with two cities
            ("aa bcb", 3), // naming a holder twice changes nothing
            ("abc ", 0),
            (" ", 0),
        ] {
            let response = by_pattern(&flatmates, text, asked).unwrap();
            let result = &response.disclosed_result;
            assert_eq!(result.rows.len(), rows, "{asked:?}");
            assert_eq!(result.vars.len(), 3);
            assert!(response.over_threshold);
        }
    }

    /// `_:b` in the data of two holders is not the same node, not even inside a triple term.
    /// Within one holder it is.
    #[test]
    fn blank_nodes_of_two_flatmates_do_not_join() {
        let flatmates = landlords([
            "_:b ex:rent 700 ; ex:city \"Leeds\" .",
            "_:b ex:city \"York\" . ex:f ex:rent <<( _:b ex:p _:b )>> .",
            "ex:f ex:city <<( _:b ex:p _:b )>> . ex:g ex:p ex:h .",
        ]);
        let text = "PREFIX ex: <http://ex/> \
                    SELECT ?flat ?rent ?city WHERE { ?flat ex:rent ?rent ; ex:city ?city }";
        let rows = by_pattern(&flatmates, text, "abc abc")
            .unwrap()
            .disclosed_result
            .rows;
        assert_eq!(rows.len(), 2, "{rows:?}");
        let shown = format!("{rows:?}");
        assert!(shown.contains("Leeds") && !shown.contains("York"));
        let triple = rows
            .iter()
            .find(|row| matches!(row[1], Some(Term::Triple(_))));
        let triple = triple.expect("the row of ex:f");
        assert_ne!(triple[1], triple[2]);

        // The same with a fragment of each flatmate's own.
        let mut flatmates = landlords([
            "_:b ex:rent 700 .",
            "_:b ex:city \"York\" .",
            "_:b ex:postcode \"LS1\" .",
        ]);
        for (flatmate, fragment) in
            flatmates
                .iter_mut()
                .zip([FRAGMENTS[0], FRAGMENTS[1], FRAGMENTS[3]])
        {
            flatmate.disclosed_fragment = fragment;
        }
        let backend = ShamirBackend::new_seeded(3, 0x4257).unwrap();
        let response = run_federated(&backend, &flatmates, &fed_query(1)).unwrap();
        assert!(response.disclosed_result.is_empty());
    }

    #[test]
    fn a_query_that_cannot_be_asked_by_pattern_is_refused() {
        let flatmates = landlords(LANDLORD_DOCS);
        let rent = "?flat ex:rent ?rent";
        let cases = [
            ("SELECT * WHERE { ?flat ex:rent }", "a", "not valid"),
            ("ASK { RENT }", "a", "plain SELECT"),
            ("SELECT DISTINCT ?flat WHERE { RENT }", "a", "plain SELECT"),
            ("SELECT * WHERE { RENT } LIMIT 1", "a", "plain SELECT"),
            ("SELECT * FROM ex:g WHERE { RENT }", "a", "plain SELECT"),
            (
                "SELECT * WHERE { RENT FILTER(?rent > 1) }",
                "a",
                "something else",
            ),
            (
                "SELECT * WHERE { RENT OPTIONAL { ?flat ex:city ?c } }",
                "a a",
                "something else",
            ),
            ("SELECT * WHERE { ?flat ex:rent [] }", "a", "blank node"),
            ("SELECT * WHERE { [] ex:rent ?flat }", "a", "blank node"),
            (
                "SELECT * WHERE { ?flat ex:rent <<( ?x ex:p ?y )>> }",
                "a",
                "triple term",
            ),
            ("SELECT * WHERE { ?flat ?p ?o }", "a", "private inputs"),
            (
                "SELECT * WHERE { RENT . ?flat ex:salary ?s }",
                "a a",
                "private inputs",
            ),
            (
                "SELECT * WHERE { RENT . ?x ex:city ?y }",
                "a a",
                "join variable",
            ),
            (
                "SELECT * WHERE { RENT }",
                "a a",
                "1 triple patterns, but holders are named for 2",
            ),
            ("SELECT * WHERE { RENT }", "ax", "nobody is not the name"),
        ];
        for (query, asked, reason) in cases {
            let text = format!("PREFIX ex: <http://ex/> {}", query.replace("RENT", rent));
            let error = by_pattern(&flatmates, &text, asked).unwrap_err();
            assert!(
                matches!(&error, MpcError::Protocol(m) if m.contains(reason)),
                "{query}: {error:?}"
            );
        }

        let mut twice = landlords(LANDLORD_DOCS);
        twice[1].holder =
            Holder::from_rdf("alice", "<http://ex/x> <http://ex/salary> 1 .", "turtle").unwrap();
        let text = "PREFIX ex: <http://ex/> SELECT * WHERE { ?flat ex:rent ?rent }";
        let error = by_pattern(&twice, text, "a").unwrap_err();
        assert!(matches!(&error, MpcError::Protocol(m) if m.contains("exactly one")));
    }

    /// Two holders run with a third compute party that has no input, and so do two holders
    /// with three of them. The answer is the plaintext one.
    #[test]
    fn two_holders_can_run_with_compute_parties_that_have_no_input() {
        let query = "PREFIX ex: <http://ex/> SELECT ?flat ?rent ?city \
                     WHERE { ?flat ex:rent ?rent . ?flat ex:city ?city }";
        let q = FederatedQuery {
            federated_query: query,
            ..fed_query(100_000)
        };
        let expected = union_store_eval_from_docs(&four_docs()[..2], query);
        assert_eq!(expected.rows.len(), 1);
        for parties in [2, 3, 5] {
            let backend = ShamirBackend::new_seeded(parties, 0x7380).unwrap();
            for (salaries, over) in [([60_000, 40_001], true), ([60_000, 40_000], false)] {
                let holders = [
                    flatmate(0, "alice", salaries[0], "did:example:hr-acme#k1"),
                    flatmate(1, "bob", salaries[1], "did:example:hr-globex#k1"),
                ];
                let resp = run_federated(&backend, &holders, &q);
                if parties == 2 {
                    // Each holder would see the other's input.
                    assert!(
                        matches!(resp, Err(MpcError::Protocol(m)) if m.contains("add a third"))
                    );
                    continue;
                }
                let resp = resp.unwrap();
                assert_eq!(resp.over_threshold, over);
                assert_eq!(resp.statement.disclosed_result, expected);
            }
        }
    }

    fn signing_keys() -> Vec<HolderSigningKey> {
        (1..=4)
            .map(|i| HolderSigningKey::from_seed(&[i; 32]))
            .collect()
    }

    /// The verifier's list of the four flatmates. It may have any order.
    fn roster() -> Vec<(HolderId, HolderPublicKey)> {
        four_flatmates([1; 4])
            .iter()
            .zip(&signing_keys())
            .map(|(fm, key)| (fm.holder.id().clone(), key.public_key()))
            .rev()
            .collect()
    }

    /// Four flatmates, their keys, and the terms their verifier builds.
    fn signed_run(
        salaries: [u64; 4],
        challenge: u8,
    ) -> (SignedFederatedResponse, RunTerms, FederatedQuery<'static>) {
        let flatmates = four_flatmates(salaries);
        let mut word = [0u8; 32];
        word[31] = challenge;
        let challenge = VerifierChallenge::from_word(crate::FieldWord::from_be_bytes(word));
        let query = fed_query(100_000);
        let terms = signed_run_terms(&query, challenge, roster()).unwrap();
        let backend = ShamirBackend::new_seeded(4, 0x7380).unwrap();
        let signed =
            run_federated_signed(&backend, &flatmates, &query, challenge, &signing_keys()).unwrap();
        (signed, terms, query)
    }

    #[test]
    fn four_issuers_endorse_threshold_inputs() {
        use crate::signed_outcome::issuer::{endorse, verify, Endorsements, Issuers};
        for (salaries, expected) in [
            ([30_000, 28_000, 26_000, 24_000], true),
            ([25_000; 4], false),
        ] {
            let (signed, terms, query) = signed_run(salaries, 7);
            let mut signatures = Endorsements::new();
            let mut issuers = Issuers::new();
            for ((flatmate, value), opening) in four_flatmates(salaries)
                .iter()
                .zip(salaries)
                .zip(&signed.openings)
            {
                let key = HolderSigningKey::generate();
                let holder = flatmate.holder.id();
                let signature = endorse(&terms, holder, value, *opening.nonce(), &key).unwrap();
                signatures.insert(holder.clone(), signature);
                issuers.insert(
                    holder.clone(),
                    (flatmate.issuer_key.clone(), key.public_key()),
                );
            }
            let mut seen = crate::InMemorySeenChallenges::new();
            verify_signed_response(&signed.response, &signed.outcome, &query, &terms, &mut seen)
                .unwrap();
            assert_eq!(
                verify(&terms, &signed.outcome, &issuers, &signatures).unwrap(),
                crate::key_set_digest(&signed.response.statement.disclosed_key_set)
            );
            assert_eq!(signed.response.verdict(), expected);
            assert_eq!(seen.len(), 1);
        }
    }

    #[test]
    fn a_signed_run_verifies_once_and_passes_an_audit() {
        use crate::InMemorySeenChallenges;
        for salaries in [[30_000, 28_000, 26_000, 24_000], [1, 2, 3, 4]] {
            let (signed, terms, q) = signed_run(salaries, 1);
            let SignedFederatedResponse {
                response, outcome, ..
            } = &signed;
            assert_eq!(
                response.over_threshold,
                salaries.iter().sum::<u64>() > 100_000
            );
            let mut seen = InMemorySeenChallenges::new();
            verify_signed_response(response, outcome, &q, &terms, &mut seen).unwrap();
            let replay = verify_signed_response(response, outcome, &q, &terms, &mut seen);
            assert_eq!(
                replay,
                Err(crate::BindingError::ChallengeReplayed.into()),
                "a challenge is good for one check"
            );
            audit_signed_response(response, outcome, &q, &terms, &signed.openings).unwrap();
        }
    }

    /// Changing any field of the response, the query or the terms makes the check fail, and
    /// the failed check spends the challenge.
    #[test]
    fn a_signed_response_cannot_be_changed() {
        use crate::{InMemorySeenChallenges, SeenChallenges};
        let (signed, terms, q) = signed_run([30_000, 28_000, 26_000, 24_000], 1);
        let changes: [fn(&mut FederatedResponse); 10] = [
            |r| r.verdict_partial.holder = HolderId::new("mallory"),
            |r| {
                r.disclosed_result.holder = HolderId::new("mallory");
                r.statement.disclosed_result.holder = HolderId::new("mallory");
            },
            |r| r.over_threshold = false,
            |r| {
                r.over_threshold = false;
                r.verdict_partial.rows[0][0] = Some(oxrdf::Literal::from(false).into());
            },
            |r| r.disclosed_result.rows.clear(),
            |r| r.statement.disclosed_result.rows.clear(),
            |r| {
                r.disclosed_result.rows.clear();
                r.statement.disclosed_result.rows.clear();
            },
            |r| {
                r.statement.disclosed_key_set.pop();
            },
            |r| r.statement.query.push(' '),
            |r| r.statement.challenge[31] ^= 1,
        ];
        for (i, change) in changes.iter().enumerate() {
            let mut response = signed.response.clone();
            change(&mut response);
            let mut seen = InMemorySeenChallenges::new();
            let checked = verify_signed_response(&response, &signed.outcome, &q, &terms, &mut seen);
            assert!(checked.is_err(), "change {i}");
            assert!(seen.burn(terms.challenge()).is_err(), "change {i}");
            let audit =
                audit_signed_response(&response, &signed.outcome, &q, &terms, &signed.openings);
            assert!(audit.is_err(), "change {i}");
        }

        // Another threshold gives another meaning to the same verdict bit, and another join
        // variable to the same rows.
        let mut seen = InMemorySeenChallenges::new();
        let other_join = FederatedQuery {
            join_var: Variable::new_unchecked("other"),
            ..fed_query(q.threshold)
        };
        let more_parameters = FederatedQuery {
            public_parameters: &[b"plan"],
            ..fed_query(q.threshold)
        };
        for other in [fed_query(90_000), other_join, more_parameters] {
            let other_terms = signed_run_terms(&other, *terms.challenge(), roster()).unwrap();
            for terms in [&terms, &other_terms] {
                seen = InMemorySeenChallenges::new();
                let (response, outcome) = (&signed.response, &signed.outcome);
                assert!(
                    verify_signed_response(response, outcome, &other, terms, &mut seen).is_err()
                );
            }
        }
        // The evidence of one run says nothing about another challenge.
        let (_, later, _) = signed_run([30_000, 28_000, 26_000, 24_000], 2);
        assert_eq!(
            verify_signed_response(&signed.response, &signed.outcome, &q, &later, &mut seen),
            Err(crate::BindingError::ChallengeMismatch.into())
        );
    }

    /// The query digest of a run, computed with an independent script from the definition of
    /// `query_digest`. The first value is the digest from before public parameters existed.
    #[test]
    fn public_parameters_extend_the_query_digest_without_ambiguity() {
        let digest = |public_parameters: &[&[u8]]| {
            let query = FederatedQuery {
                join_var: Variable::new_unchecked("flat"),
                federated_query: "ASK { ?s ?p ?o }",
                threshold: 100_000,
                public_parameters,
            };
            let terms = signed_run_terms(&query, VerifierChallenge::fresh(), roster()).unwrap();
            let bytes = terms.query().as_be_bytes().iter();
            bytes.map(|b| format!("{b:02x}")).collect::<String>()
        };
        assert_eq!(
            digest(&[]),
            "004f195339587fc8ef809e8953477b623d51628301aaf49afd5725ff50966c0e"
        );
        assert_eq!(
            digest(&[b"ab", b"c"]),
            "00a8eab84c5d03ab6a88960a3f4b0dc96b63f431357bac97bbb47223850ba1fd"
        );
        // Neither moving a boundary, nor an empty parameter, nor another order is the same.
        let lists: [&[&[u8]]; 8] = [
            &[],
            &[b""],
            &[b"", b""],
            &[b"abc"],
            &[b"ab", b"c"],
            &[b"a", b"bc"],
            &[b"c", b"ab"],
            &[b"ab", b"c", b""],
        ];
        let digests: std::collections::BTreeSet<_> = lists.iter().map(|l| digest(l)).collect();
        assert_eq!(digests.len(), lists.len());
    }

    /// A run with public parameters verifies only for a verifier that has the same ones.
    #[test]
    fn a_signed_run_is_bound_to_its_public_parameters() {
        use crate::InMemorySeenChallenges;
        let query = |public_parameters| FederatedQuery {
            public_parameters,
            ..fed_query(100_000)
        };
        let challenge = VerifierChallenge::fresh();
        let backend = ShamirBackend::new_seeded(4, 0x4853).unwrap();
        let flatmates = four_flatmates([30_000, 28_000, 26_000, 24_000]);
        let agreed: &[&[u8]] = &[b"plan", b"descriptors"];
        let signed = run_federated_signed(
            &backend,
            &flatmates,
            &query(agreed),
            challenge,
            &signing_keys(),
        )
        .unwrap();
        let others: [&[&[u8]]; 4] = [
            &[],
            &[b"plan"],
            &[b"descriptors", b"plan"],
            &[b"plan", b"descriptorz"],
        ];
        for (parameters, accepted) in [(agreed, true)]
            .into_iter()
            .chain(others.map(|other| (other, false)))
        {
            let query = query(parameters);
            let terms = signed_run_terms(&query, challenge, roster()).unwrap();
            let (response, outcome) = (&signed.response, &signed.outcome);
            let mut seen = InMemorySeenChallenges::new();
            let verified = verify_signed_response(response, outcome, &query, &terms, &mut seen);
            assert_eq!(verified.is_ok(), accepted, "{parameters:?}: {verified:?}");
            let audited =
                audit_signed_response(response, outcome, &query, &terms, &signed.openings);
            assert_eq!(audited.is_ok(), accepted, "{parameters:?}: {audited:?}");
        }
    }

    /// Every holder signs the response, whether it is right or not.
    fn sign_by_all(
        terms: &RunTerms,
        response: &FederatedResponse,
        commitments: Vec<crate::SignedCommitment>,
        openings: &[InputOpening],
    ) -> SignedOutcome {
        let statement = response_digest(response, terms);
        let signatures = signing_keys()
            .iter()
            .zip(openings)
            .map(|(key, opening)| {
                let accepted = accept_commitments(terms, &commitments, opening, key).unwrap();
                accepted.sign_outcome(&statement).unwrap()
            })
            .collect();
        SignedOutcome {
            commitments,
            signatures,
        }
    }

    /// The audit wants one value from each holder that a run accepts, even where the sum would
    /// give the right verdict.
    #[test]
    fn an_audit_refuses_a_commitment_that_no_run_could_have_used() {
        let salaries = [30_000, 28_000, 26_000, 24_000];
        let (signed, terms, q) = signed_run(salaries, 1);
        let max = (crate::field::P - 1) / 4;
        for (first, refusal) in [
            (vec![30_000], None),
            (vec![], Some("exactly one value")),
            (vec![15_000, 15_000], Some("exactly one value")),
            (vec![max], None),
            (vec![max + 1], Some("larger than any run accepts")),
        ] {
            let (commitments, openings): (Vec<_>, Vec<_>) = four_flatmates(salaries)
                .iter()
                .zip(&signing_keys())
                .zip(salaries)
                .enumerate()
                .map(|(i, ((fm, key), salary))| {
                    let values = if i == 0 { first.clone() } else { vec![salary] };
                    commit_inputs(&terms, fm.holder.id(), key, &values).unwrap()
                })
                .unzip();
            let outcome = sign_by_all(&terms, &signed.response, commitments, &openings);
            let audit = audit_signed_response(&signed.response, &outcome, &q, &terms, &openings);
            match (audit, refusal) {
                (Ok(()), None) => {}
                (Err(e), Some(part)) if e.to_string().contains(part) => {}
                (audit, _) => panic!("expected {refusal:?}, got {audit:?}"),
            }
        }
    }

    /// If a holder shares another input than it committed to, the signatures still verify
    /// and only the audit finds it.
    #[test]
    fn an_audit_finds_a_verdict_that_the_committed_inputs_do_not_give() {
        use crate::InMemorySeenChallenges;
        let committed = [30_000, 28_000, 26_000, 24_000];
        let (signed, terms, q) = signed_run(committed, 1);
        let backend = ShamirBackend::new_seeded(4, 0x7380).unwrap();
        let mut response = evaluate(
            &backend,
            None,
            &four_flatmates(committed),
            &[0; 4],
            &q,
            &Default::default(),
            None,
        )
        .unwrap();
        response.statement.challenge = signed.response.statement.challenge.clone();
        assert!(!response.over_threshold);
        let commitments = signed.outcome.commitments.clone();
        let outcome = sign_by_all(&terms, &response, commitments, &signed.openings);
        let mut seen = InMemorySeenChallenges::new();
        verify_signed_response(&response, &outcome, &q, &terms, &mut seen).unwrap();
        let audit = audit_signed_response(&response, &outcome, &q, &terms, &signed.openings);
        assert!(matches!(audit, Err(MpcError::Protocol(m)) if m.contains("committed inputs")));
    }

    #[test]
    fn a_signed_run_needs_one_key_per_flatmate() {
        let backend = ShamirBackend::new_seeded(4, 1).unwrap();
        let challenge = VerifierChallenge::fresh();
        let keys = [HolderSigningKey::from_seed(&[1; 32])];
        let run = |keys: &[HolderSigningKey]| {
            run_federated_signed(
                &backend,
                &four_flatmates([1; 4]),
                &fed_query(1),
                challenge,
                keys,
            )
            .map(drop)
        };
        assert!(matches!(run(&keys), Err(MpcError::Protocol(m)) if m.contains("1 signing keys")));
    }

    /// The per-operator routing (RQ2a) is explicit & correct: the membership join
    /// is Disclosed, the salary aggregate + threshold are Hidden with the right
    /// OperatorClass — and the per-operator security tier reads off the backend.
    #[test]
    fn per_operator_routing_is_explicit() {
        let flatmates = four_flatmates([30_000, 28_000, 26_000, 24_000]);
        let backend = ShamirBackend::new_seeded(4, 5).unwrap();
        let resp = run_federated(&backend, &flatmates, &fed_query(100_000)).unwrap();

        assert_eq!(resp.routing.len(), 3);
        // The membership join is disclosed (crypto-free, in the clear).
        assert_eq!(resp.routing[0].routing, Routing::Disclosed);
        assert!(resp.routing[0].operator.contains("membership-join"));
        // The salary aggregate is hidden, a LinearAggregate.
        assert_eq!(
            resp.routing[1].routing,
            Routing::Hidden(OperatorClass::LinearAggregate)
        );
        // The threshold is hidden, a Comparison.
        assert_eq!(
            resp.routing[2].routing,
            Routing::Hidden(OperatorClass::Comparison)
        );

        // The Comparison operator's tier is honest-majority semi-honest-only
        // (the secure-threshold's stated tier), read straight off the backend.
        let cmp_desc: SecurityDescriptor = backend.operator_security(OperatorClass::Comparison);
        assert_eq!(
            cmp_desc,
            SecurityDescriptor::semi_honest_only(backend.parties(), backend.threshold())
        );
    }

    /// Differential robustness: across several flatmate salary tuples (mixing over
    /// / under / at the threshold) and party counts, the secure verdict matches
    /// the plaintext threshold AND the disclosed result matches the union store.
    #[test]
    fn differential_across_salary_tuples() {
        let tuples: &[[u64; 4]] = &[
            [0, 0, 0, 0],                     // 0, under
            [25_000, 25_000, 25_000, 25_001], // just over
            [25_000, 25_000, 25_000, 24_999], // just under
            [50_000, 50_000, 50_000, 50_000], // well over
            [1, 2, 3, 4],                     // tiny, under
            [100_000, 1, 0, 0],               // over via one big salary
        ];
        for (i, &salaries) in tuples.iter().enumerate() {
            let plaintext_sum: u64 = salaries.iter().sum();
            let flatmates = four_flatmates(salaries);
            let backend =
                ShamirBackend::new_seeded(4, (i as u64).wrapping_mul(101).wrapping_add(3)).unwrap();
            let resp = run_federated(&backend, &flatmates, &fed_query(100_000)).unwrap();

            assert_eq!(
                resp.over_threshold,
                plaintext_sum > 100_000,
                "tuple {salaries:?}: secure verdict disagreed with plaintext sum {plaintext_sum}"
            );
            let expected = union_store_eval_from_docs(&four_docs(), FEDERATED_QUERY);
            assert_eq!(
                resp.statement.disclosed_result, expected,
                "tuple {salaries:?}: disclosed result must equal union-store eval"
            );
        }
    }

    /// The whole run without a dealer: the same answers as with one, and no dealer is made.
    #[test]
    fn a_run_without_a_dealer_agrees_with_the_dealer_run() {
        let backend = ShamirBackend::new(4).unwrap();
        for salaries in [
            [25_000, 25_000, 25_000, 25_001],
            [25_000, 25_000, 25_000, 25_000],
            [0, 0, 0, 0],
        ] {
            let q = fed_query(100_000);
            let with_dealer = run_federated(&backend, &four_flatmates(salaries), &q).unwrap();
            let mut source = crate::coin_toss::CoinTossRandomness::new(4).unwrap();
            crate::shamir::dealer_mints::reset();
            let without =
                run_federated_through(&backend, &mut source, &four_flatmates(salaries), &q)
                    .unwrap();
            assert_eq!(crate::shamir::dealer_mints::count(), 0);
            assert_eq!(
                without.over_threshold,
                salaries.iter().sum::<u64>() > 100_000
            );
            assert_eq!(without.over_threshold, with_dealer.over_threshold);
            assert_eq!(without.disclosed_result, with_dealer.disclosed_result);
            assert_eq!(without.verdict_partial, with_dealer.verdict_partial);
        }
    }

    /// The bound on a holder's input is the same without a dealer, and a source for another
    /// party count or without input sharing is refused.
    #[test]
    fn a_run_without_a_dealer_keeps_the_refusals() {
        use crate::coin_toss::CoinTossRandomness;
        let backend = ShamirBackend::new(4).unwrap();
        let q = fed_query(100_000);
        let run = |source: &mut dyn DistributedRandomness, salaries| {
            run_federated_through(&backend, source, &four_flatmates(salaries), &q).map(|_| ())
        };
        let err = run(&mut CoinTossRandomness::new(4).unwrap(), [1 << 59; 4]).unwrap_err();
        assert!(matches!(&err, MpcError::Protocol(m) if m.contains("private input exceeds")));
        let err = run(&mut CoinTossRandomness::new(5).unwrap(), [1; 4]).unwrap_err();
        assert!(matches!(&err, MpcError::Protocol(m) if m.contains("would not compose")));
        let mut prss = crate::prss::PrssRandomness::with_simulated_setup(4).unwrap();
        assert!(matches!(
            run(&mut prss, [1; 4]),
            Err(MpcError::NotYetImplemented { .. })
        ));
    }

    /// An empty federation is a fail-closed Protocol error, not a panic.
    #[test]
    fn empty_federation_fails_closed() {
        let backend = ShamirBackend::new_seeded(2, 1).unwrap();
        let err = run_federated(&backend, &[], &fed_query(100_000)).unwrap_err();
        assert!(matches!(err, MpcError::Protocol(_)));
    }

    /// HONESTY pin: the collaborative proof STAYS the stub. The driver assembles
    /// the ProofStatement structure with the real disclosed result, but proving it
    /// is still the honest NotYetImplemented (no faked proof). We exercise the
    /// deferred trait method to confirm it fails closed even though the statement
    /// is now real.
    #[test]
    fn proof_prove_stays_the_honest_stub() {
        use crate::backend::{
            AbortKind, AdversaryModel, BackendInfo, CorruptionThreshold, OutputGuarantee,
            PublicVerifiability,
        };
        use crate::join::JoinPlan as JP;
        use crate::proof::{CollaborativeProof, Proof};

        let flatmates = four_flatmates([30_000, 28_000, 26_000, 24_000]);
        let backend = ShamirBackend::new_seeded(4, 9).unwrap();
        let resp = run_federated(&backend, &flatmates, &fed_query(100_000)).unwrap();
        // The statement is REAL (its disclosed_result is non-empty & matches the
        // union store), yet proving stays deferred.
        assert!(!resp.statement.disclosed_result.is_empty());

        // A do-nothing backend + stub prover, exactly as the proof module's own
        // contract test: prove() must fail with a gate-naming NotYetImplemented.
        struct StubBackend;
        impl MpcBackend for StubBackend {
            type Share = ();
            fn info(&self) -> BackendInfo {
                BackendInfo::new(
                    "stub",
                    SecurityDescriptor {
                        adversary: AdversaryModel::SemiHonest,
                        output_guarantee: OutputGuarantee::Abort(AbortKind::Selective),
                        threshold: CorruptionThreshold::HonestMajority { t: 1 },
                        public_verifiability: PublicVerifiability(false),
                    },
                    0,
                )
            }
            fn share_private_input(&self, _h: &Holder) -> Result<Vec<()>, MpcError> {
                Err(MpcError::not_yet("share", "M3"))
            }
            fn run_secure(&self, _s: &[()]) -> Result<Vec<()>, MpcError> {
                Err(MpcError::not_yet("run", "M3"))
            }
            fn reconstruct_disclosed(&self, _s: &[()]) -> Result<PartialResult, MpcError> {
                Err(MpcError::not_yet("reconstruct", "M3"))
            }
        }
        struct StubProof;
        impl CollaborativeProof<StubBackend> for StubProof {
            fn prove(
                &self,
                _b: &StubBackend,
                _s: &ProofStatement,
                _j: &[JP],
            ) -> Result<Proof, MpcError> {
                Err(MpcError::not_yet(
                    "collaborative proof of correct + attested-source result",
                    "ZK foundation #3/#4/#5/#6/#8/#9/#12 + Q1 distributed-attestation spike (M4)",
                ))
            }
            fn verify(&self, _s: &ProofStatement, _p: &Proof) -> Result<bool, MpcError> {
                Err(MpcError::not_yet("verify", "ZK foundation + M4"))
            }
        }
        let err = StubProof
            .prove(&StubBackend, &resp.statement, &[])
            .unwrap_err();
        match err {
            MpcError::NotYetImplemented { gated_on, .. } => {
                assert!(gated_on.contains("Q1"), "proof.prove stays gated on Q1");
            }
            other => panic!("expected NotYetImplemented, got {other:?}"),
        }
    }

    /// Determinism: the disclosed key-set `K` is a SET, so caller order
    /// and multiplicity must NOT affect the assembled `ProofStatement`. Two runs
    /// over the SAME logical key-set — one with the issuer keys in a permuted caller
    /// order, one with a DUPLICATE key — must both yield the SAME canonical
    /// `disclosed_key_set` (sorted, de-duplicated), and hence the same statement
    /// shape, so the (deferred) proof's public-inputs digest is reproducible.
    #[test]
    fn disclosed_key_set_is_canonical_set_order_and_multiplicity_invariant() {
        let salaries = [30_000u64, 28_000, 26_000, 24_000];

        // Run A: keys in one caller order.
        let keys_a = [
            "did:example:hr-acme#k1",
            "did:example:hr-globex#k1",
            "did:example:hr-initech#k1",
            "did:example:hr-umbrella#k1",
        ];
        // Run B: the SAME logical key-set, but a DIFFERENT caller order AND a
        // duplicate (acme repeated, umbrella dropped here is NOT what we want — we
        // keep the same set). Permute + duplicate one key: the canonical form must
        // collapse the dup and re-sort, so A and B must match.
        let keys_b = [
            "did:example:hr-umbrella#k1",
            "did:example:hr-acme#k1",
            "did:example:hr-initech#k1",
            "did:example:hr-acme#k1", // DUPLICATE of acme (globex absent on purpose)
        ];

        let make = |keys: [&str; 4]| {
            let members = ["alice", "bob", "carol", "dave"];
            (0..4)
                .map(|i| flatmate(i, members[i], salaries[i], keys[i]))
                .collect::<Vec<_>>()
        };

        let backend = ShamirBackend::new_seeded(4, 0xCA70).unwrap();
        let resp_a = run_federated(&backend, &make(keys_a), &fed_query(100_000)).unwrap();

        // For B we need the SAME logical set as A. A = {acme, globex, initech, umbrella}.
        // To exercise both invariants (order + multiplicity) within a 4-flatmate
        // federation, B uses {umbrella, acme, initech, acme} which is the SET
        // {acme, initech, umbrella}. So compare B against a from-scratch canonical
        // of exactly those keys rather than against A.
        let resp_b = run_federated(&backend, &make(keys_b), &fed_query(100_000)).unwrap();

        // Run A: distinct keys → canonical is the 4 keys, sorted.
        let mut expected_a: Vec<String> = keys_a.iter().map(|k| k.to_string()).collect();
        expected_a.sort();
        expected_a.dedup();
        assert_eq!(resp_a.statement.disclosed_key_set, expected_a);
        assert!(
            resp_a
                .statement
                .disclosed_key_set
                .windows(2)
                .all(|w| w[0] < w[1]),
            "canonical key-set must be strictly sorted with no duplicates"
        );

        // Run B: duplicate collapses, order does not matter → canonical = sorted set.
        let mut expected_b: Vec<String> = keys_b.iter().map(|k| k.to_string()).collect();
        expected_b.sort();
        expected_b.dedup();
        assert_eq!(resp_b.statement.disclosed_key_set, expected_b);
        assert_eq!(
            resp_b.statement.disclosed_key_set.len(),
            3,
            "the duplicated acme key must collapse to a single set element"
        );
        assert!(
            resp_b
                .statement
                .disclosed_key_set
                .windows(2)
                .all(|w| w[0] < w[1]),
            "canonical key-set must be strictly sorted with no duplicates"
        );

        // Pure permutation invariance over the SAME set: re-running A with the keys
        // in a shuffled caller order must give a byte-identical canonical key-set.
        let keys_a_permuted = [
            "did:example:hr-initech#k1",
            "did:example:hr-umbrella#k1",
            "did:example:hr-acme#k1",
            "did:example:hr-globex#k1",
        ];
        let resp_a_perm =
            run_federated(&backend, &make(keys_a_permuted), &fed_query(100_000)).unwrap();
        assert_eq!(
            resp_a_perm.statement.disclosed_key_set, resp_a.statement.disclosed_key_set,
            "same logical key-set in a different caller order must yield the SAME canonical \
             disclosed_key_set (and thus the same statement shape)"
        );
    }

    #[test]
    fn verdict_partial_refuses_short_and_long_rows_before_reading_a_cell() {
        // A one-cell boolean would previously be accepted regardless of vars.
        // Also exercise empty rows so moving validation past the first index
        // cannot substitute a different refusal for the shape diagnostic.
        for (arity, width) in [(1, 0), (2, 1), (0, 1), (1, 2)] {
            let p = PartialResult {
                holder: HolderId::new("verdict-holder"),
                vars: (0..arity)
                    .map(|i| oxrdf::Variable::new_unchecked(format!("v{i}")))
                    .collect(),
                rows: vec![vec![
                    Some(oxrdf::Term::Literal(oxrdf::Literal::from(true)));
                    width
                ]],
            };
            assert_eq!(
                verdict_from_partial(&p),
                Err(MpcError::Protocol(format!(
                    "holder verdict-holder expected arity {arity} at row 0"
                )))
            );
        }
    }

    #[test]
    fn verdict_partial_refuses_duplicate_variables() {
        for (names, column) in [(vec!["a", "a"], 1), (vec!["a", "b", "a"], 2)] {
            let p = PartialResult {
                holder: HolderId::new("verdict-holder"),
                vars: names
                    .into_iter()
                    .map(oxrdf::Variable::new_unchecked)
                    .collect(),
                rows: vec![vec![None; column + 1]],
            };
            assert_eq!(
                verdict_from_partial(&p),
                Err(MpcError::Protocol(format!(
                    "holder verdict-holder repeats a projected variable at column {column} (expected arity {})",
                    p.vars.len(),
                )))
            );
        }
    }

    /// The verdict-partial refusals name the binding's kind, never its content.
    #[test]
    fn verdict_partial_refusals_are_value_free() {
        use crate::partial::{HolderId, PartialResult};
        use oxrdf::{Literal, NamedNode, Term, Variable};
        let one = |slot: Option<Term>| PartialResult {
            holder: HolderId::new("h"),
            vars: vec![Variable::new("v").unwrap()],
            rows: vec![vec![slot]],
        };
        let shown = |e: &MpcError| format!("{} || {:?}", e, e);

        let err = verdict_from_partial(&one(Some(Term::Literal(Literal::new_simple_literal(
            "maybe-313131",
        )))))
        .unwrap_err();
        let text = shown(&err);
        assert!(
            !text.contains("313131") && !text.contains("maybe"),
            "{}",
            text
        );

        let err = verdict_from_partial(&one(Some(Term::NamedNode(
            NamedNode::new("http://ex/v-424242").unwrap(),
        ))))
        .unwrap_err();
        let text = shown(&err);
        assert!(!text.contains("424242"), "{}", text);
        assert!(text.contains("got an IRI"), "{}", text);
    }
}
