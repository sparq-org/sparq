//! **Phase 5b** (#4853) — the plan in the terms of a signed run (design record §9.1).
//!
//! The planner is not trusted. So each holder recomputes the plan before it commits to an input,
//! and the verifier recomputes it before it checks a response. Both call [`accept_plan`], with
//! their own copies of the query and the descriptors. It returns two digests, the
//! [`PlanParameters`]:
//!
//! - the **plan digest** ([`PlanCommitment::plan_digest`]), and
//! - a **descriptor digest** over the source and privacy descriptors and the routing policy, from
//!   which the plan was computed.
//!
//! The caller passes them to `sparq-mpc` as public parameters of the query
//! ([`FederatedQuery::public_parameters`](sparq_mpc::FederatedQuery::public_parameters)). They
//! become part of the query digest, so every input commitment and every signature covers them.
//!
//! # When a wrong plan is refused
//!
//! | What is wrong | Who refuses | When |
//! |---|---|---|
//! | The claimed plan is not the recomputed one: a source left out, another route, class or operand | Every holder: [`SeamError::PlanDiverged`] | Before it commits |
//! | A descriptor is missing, extra or repeated for the roster | Every holder: [`SeamError::DescriptorMismatch`] | Before it commits |
//! | A holder's own descriptor was changed | That holder: [`SeamError::DescriptorMismatch`] | Before it commits |
//! | The run routes an operator in another way than the plan, for example discloses what the plan hides | Every holder: [`SeamError::RunRoutedDifferently`] | Before it commits |
//! | A hidden operator of the plan reads something else than the private input of the run, or a disclosed one reads it | Every holder: [`SeamError::RunRoutedDifferently`] | Before it commits |
//! | The plan gives a holder on the roster no part in the private input, for example because it declared that it does not participate | Every holder: [`SeamError::DescriptorMismatch`] | Before it commits |
//! | The plan discloses a predicate that a holder keeps private | Every holder: [`SeamError::PlanNotRatified`] | Before it commits |
//! | Holders have different plans, descriptors or policies | [`accept_commitments`](sparq_mpc::accept_commitments): `BadSignature` | Before anything is shared |
//! | The verifier has another plan, descriptor or policy | [`verify_signed_response`](sparq_mpc::verify_signed_response): `BadSignature` | After the run |
//!
//! # What this does not show
//!
//! - The signatures show that the holders **accepted** the plan, not that they **followed** it.
//!   They are evidence for an audit, not a proof. In particular
//!   [`run_federated_signed`](sparq_mpc::run_federated_signed) takes no plan. The parties
//!   compare the plan with [`PlanInputs::run_routing`] and [`PlanInputs::run_private_input`],
//!   which say how the run routes its operators and what it sums. That they say so truly is up to
//!   the caller.
//! - The run evaluates the `disclosed_fragment` of each holder as it is. Nothing here compares a
//!   fragment with the operands that the plan discloses; each holder checks its own.
//! - A **false descriptor** is not detected if its holder stands by it, and neither is a holder
//!   that leaves out rows. What is detected is a plan that leaves out a source which the
//!   descriptors make a candidate.
//! - The caller derives [`PlanInputs::bgp`] and [`PlanInputs::operators`] from the query text.
//!   Nothing here compares them with that text. Constants and variables of the patterns are not in
//!   the plan digest; the text is in the query digest.
//! - The recomputed plan uses the full selection. A selection that
//!   [`route_live_combinations`](crate::route_live_combinations) made smaller can differ from it,
//!   and is refused then.
//! - A holder that may not see the other descriptors cannot call this function.
//!
//! Do not give the digests to anyone who may not see the query: see
//! [`crate::binding`], "Leakage". No external audit covers this (sq-qhy4).
//!
//! # Example
//!
//! Three flatmates disclose a fact about their flat and keep their salaries private.
//!
//! ```
//! use sparq_fedplan::{Bgp, PredPartition, SourceDescriptor, SourceId, Term, TriplePattern, Var};
//! use sparq_fedplan_mpc::{
//!     accept_plan, plan_query, Operand, PlanInputs, PlanParty, QueryOperator, RoutingPolicy,
//!     SourcePrivacyDescriptor,
//! };
//! use sparq_mpc::{
//!     federated_routing, run_federated_signed, signed_run_terms, verify_signed_response,
//!     FederatedQuery, Flatmate, Holder, HolderSigningKey, InMemorySeenChallenges, OperatorClass,
//!     ShamirBackend, VerifierChallenge, FEDERATED_PRIVATE_INPUT,
//! };
//!
//! let names = ["alice", "bob", "carol"];
//! let facts = ["http://ex/rent", "http://ex/city", "http://ex/landlord"];
//! let salary = FEDERATED_PRIVATE_INPUT;
//! let pattern = |s: &str, p: &str, o: &str| {
//!     let var = |name| Term::Var(Var::new(name));
//!     TriplePattern::new(var(s), Term::Iri(p.into()), var(o))
//! };
//!
//! // Known to all parties: the query, the descriptors that the holders published, the roster.
//! let bgp = Bgp::new(vec![
//!     pattern("flat", facts[0], "rent"),
//!     pattern("flat", facts[1], "city"),
//!     pattern("flat", facts[2], "landlord"),
//!     pattern("p", salary, "salary"), // what the holders put into the sum
//! ]);
//! let salaries = || vec![Operand::Predicate(salary.into())];
//! let operators = [
//!     QueryOperator::new(
//!         "membership-join (global-IRI key-on-key)",
//!         OperatorClass::EqualityJoin,
//!         facts.map(|p| Operand::GlobalIri { predicate: p.into() }).to_vec(),
//!     ),
//!     QueryOperator::new("salary-cumulative-sum", OperatorClass::LinearAggregate, salaries()),
//!     QueryOperator::new("salary-threshold (> 100000)", OperatorClass::Comparison, salaries()),
//! ];
//! let partition = |p: &str| PredPartition {
//!     predicate: p.into(),
//!     triples: 1,
//!     distinct_subjects: 1,
//!     distinct_objects: 1,
//! };
//! let sources: Vec<_> = (0..3)
//!     .map(|i| {
//!         SourceDescriptor::builder(SourceId::new(names[i]))
//!             .total_triples(2)
//!             .predicate(partition(facts[i]))
//!             .predicate(partition(salary))
//!             .build()
//!     })
//!     .collect();
//! let privacy = names.map(|name| {
//!     facts
//!         .iter()
//!         .fold(SourcePrivacyDescriptor::builder(SourceId::new(name)), |d, p| d.public_predicate(*p))
//!         .build()
//! });
//! let keys: Vec<_> = names.iter().map(|_| HolderSigningKey::generate()).collect();
//! let holders: Vec<_> = (0..3)
//!     .map(|i| {
//!         let data = format!(
//!             "<http://ex/flat> <{}> \"x\" . <http://ex/me> <{salary}> 40000 .",
//!             facts[i]
//!         );
//!         Holder::from_rdf(names[i], &data, "turtle")
//!     })
//!     .collect::<Result<_, _>>()?;
//! let roster: Vec<_> =
//!     holders.iter().zip(&keys).map(|(h, key)| (h.id().clone(), key.public_key())).collect();
//! let run_routing = federated_routing(100_000); // what `run_federated_signed` does
//! let inputs = PlanInputs {
//!     bgp: &bgp,
//!     operators: &operators,
//!     run_routing: &run_routing,
//!     run_private_input: FEDERATED_PRIVATE_INPUT,
//!     sources: &sources,
//!     privacy: &privacy,
//!     policy: RoutingPolicy::Default,
//!     roster: &roster,
//! };
//!
//! // The planner, which nobody trusts.
//! let claimed = plan_query(&inputs)?.commitment;
//!
//! // Each holder, before it commits to an input. A real holder has its own `inputs` and builds
//! // the terms from its own result.
//! let mut accepted = Vec::new();
//! for (source, privacy) in sources.iter().zip(&privacy) {
//!     accepted.push(accept_plan(&inputs, &claimed, PlanParty::Holder { source, privacy })?);
//! }
//! let query = |public_parameters| FederatedQuery {
//!     join_var: oxrdf::Variable::new_unchecked("flat"),
//!     federated_query: "SELECT * WHERE { ?flat <http://ex/rent> ?rent ; \
//!                       <http://ex/city> ?city ; <http://ex/landlord> ?landlord }",
//!     threshold: 100_000,
//!     public_parameters,
//! };
//! let fragments = [
//!     "SELECT ?flat ?rent WHERE { ?flat <http://ex/rent> ?rent }",
//!     "SELECT ?flat ?city WHERE { ?flat <http://ex/city> ?city }",
//!     "SELECT ?flat ?landlord WHERE { ?flat <http://ex/landlord> ?landlord }",
//! ];
//! let flatmates: Vec<_> = holders
//!     .into_iter()
//!     .zip(fragments)
//!     .map(|(holder, disclosed_fragment)| Flatmate {
//!         holder,
//!         disclosed_fragment,
//!         issuer_key: "did:example:hr#1".into(),
//!     })
//!     .collect();
//! let challenge = VerifierChallenge::fresh(); // from the verifier
//! let parameters = accepted[0].as_parameters();
//! let signed = run_federated_signed(
//!     &ShamirBackend::new(3)?,
//!     &flatmates,
//!     &query(&parameters),
//!     challenge,
//!     &keys,
//! )?;
//!
//! // The verifier, with its own `inputs`.
//! let verifier = PlanParty::Verifier { max_disclosed_operands: Some(3) };
//! let parameters = accept_plan(&inputs, &claimed, verifier)?;
//! let parameters = parameters.as_parameters();
//! let query = query(&parameters);
//! let terms = signed_run_terms(&query, challenge, roster.clone())?;
//! let mut seen = InMemorySeenChallenges::new();
//! verify_signed_response(&signed.response, &signed.outcome, &query, &terms, &mut seen)?;
//! assert!(signed.response.verdict());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::collections::{BTreeMap, BTreeSet};

use sparq_fedplan::{
    Bgp, CharSet, ClassPartition, PredPartition, RetrievalCapability, SourceDescriptor, SourceId,
    Term,
};
use sparq_mpc::{FieldWord, HolderId, HolderPublicKey, OperatorRouting, Routing};

use crate::binding::{
    arity, commit_plan, digest_parts, revalidate_plan, PlanCommitment, PlanRevalidation,
};
use crate::envelope::{assemble_leakage_envelope, ratify_envelope};
use crate::live::require_operands_in;
use crate::routing::{route_operators, Operand, QueryOperator, RoutingPolicy};
use crate::seam::{LeakageEnvelope, PrivateRouting, RatificationOutcome, SeamError, SeamPhase};
use crate::selection::{select_private_sources, SelectedPrivateSources};
use crate::SourcePrivacyDescriptor;

/// Domain tag of the descriptor digest ([`PlanParameters::descriptor_digest`]).
pub const DESCRIPTOR_DOMAIN_TAG: &[u8] = b"sparq-fedplan-mpc/descriptors/v1\0";

/// Everything a plan is computed from. Each party fills it from its own values, never from
/// values that the planner sent alone.
#[derive(Debug, Clone, Copy)]
pub struct PlanInputs<'a> {
    /// Every triple pattern that the operators read, including those for private inputs.
    pub bgp: &'a Bgp,
    /// The operators of the query, in order.
    pub operators: &'a [QueryOperator],
    /// How the run routes its operators, in order. For
    /// [`run_federated_signed`](sparq_mpc::run_federated_signed) this is
    /// [`federated_routing`](sparq_mpc::federated_routing) with the threshold of the query.
    pub run_routing: &'a [OperatorRouting],
    /// The one predicate that the run reads as a private input, from **every** holder on the
    /// roster, and that all its hidden operators work on. For
    /// [`run_federated_signed`](sparq_mpc::run_federated_signed) this is
    /// [`FEDERATED_PRIVATE_INPUT`](sparq_mpc::FEDERATED_PRIVATE_INPUT).
    pub run_private_input: &'a str,
    /// The published source descriptors, one for each holder on the roster, in any order.
    pub sources: &'a [SourceDescriptor],
    /// The published privacy descriptors, one for each holder on the roster, in any order.
    pub privacy: &'a [SourcePrivacyDescriptor],
    /// The routing policy that the parties agreed on.
    pub policy: RoutingPolicy,
    /// The verifier's list of holders and keys, as for
    /// [`signed_run_terms`](sparq_mpc::signed_run_terms). The id of a source must be the id of
    /// its holder.
    pub roster: &'a [(HolderId, HolderPublicKey)],
}

/// A plan with the results of each phase.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct QueryPlan {
    /// Phase 2: the candidate sources for each pattern.
    pub selected: SelectedPrivateSources,
    /// Phase 3: the route of each operator.
    pub routing: PrivateRouting,
    /// Phase 4: what the plan discloses.
    pub envelope: LeakageEnvelope,
    /// Phase 5a: the commitment that the planner sends to the other parties.
    pub commitment: PlanCommitment,
}

/// Compute the plan. The planner calls this and sends out the commitment. [`accept_plan`]
/// calls it to recompute the plan, so both compute it in the same way.
///
/// # Errors
///
/// - [`SeamError::DescriptorMismatch`] if the source descriptors or the privacy descriptors do
///   not match the holders on the roster one to one, if a holder on the roster is not a candidate
///   for a pattern with the private input, or from a phase. The run reads that input from every
///   holder on the roster, so a holder without it has to leave the roster.
/// - [`SeamError::RunRoutedDifferently`] if the plan does not route the operators as the run
///   does, if an operator names no operand, if a hidden operator does not read the private input
///   of the run and nothing else, or if a disclosed operator reads it.
/// - [`SeamError::OperandOutsideBgp`] if an operator names a predicate that the BGP cannot bind:
///   the policy of a source that holds it might not have been asked.
pub fn plan_query(inputs: &PlanInputs<'_>) -> Result<QueryPlan, SeamError> {
    match_roster(inputs)?;
    let PlanInputs {
        bgp,
        operators,
        run_routing,
        run_private_input,
        sources,
        privacy,
        policy,
        roster,
    } = *inputs;
    require_operands_in(bgp, operators)?;
    let selected = select_private_sources(bgp, sources, privacy)?;
    let with_input: BTreeSet<&str> = selected
        .per_pattern
        .iter()
        .filter(|p| {
            matches!(&bgp.patterns[p.pattern].predicate,
                Term::Iri(iri) if iri.as_str() == run_private_input)
        })
        .flat_map(|p| p.candidates.iter().map(|c| c.source_id.0.as_str()))
        .collect();
    if let Some((holder, _)) = roster
        .iter()
        .find(|(h, _)| !with_input.contains(h.as_str()))
    {
        return Err(mismatch(
            &SourceId::new(holder.as_str()),
            "the run reads a private input of this holder, but the plan does not",
        ));
    }
    let routing = route_operators(&selected, privacy, operators, policy)?;
    // `route_operators` keeps the number and the order of the operators.
    let planned = &routing.routing;
    let same = planned
        .iter()
        .zip(operators)
        .zip(run_routing)
        .take_while(|((planned, operator), run)| {
            let mut reads = operator.operands.iter().map(Operand::predicate);
            let reads_as_run = match planned.routing {
                Routing::Hidden(_) => reads.all(|p| p == run_private_input),
                Routing::Disclosed => reads.all(|p| p != run_private_input),
            };
            planned == run && reads_as_run && !operator.operands.is_empty()
        })
        .count();
    if same != planned.len().max(run_routing.len()) {
        return Err(SeamError::RunRoutedDifferently { index: same });
    }
    let envelope = assemble_leakage_envelope(&routing, operators, &selected)?;
    let commitment = commit_plan(&selected, operators, &routing, &envelope)?;
    Ok(QueryPlan {
        selected,
        routing,
        envelope,
        commitment,
    })
}

/// The party that checks a plan, with what only that party knows.
#[derive(Debug, Clone, Copy)]
pub enum PlanParty<'a> {
    /// A holder on the roster, with **its own** copies of its two descriptors. They must say the
    /// same as the published ones. That is how a holder notices a descriptor that somebody
    /// changed, for example to keep the holder out of the plan or to widen what it discloses.
    Holder {
        /// The holder's own source descriptor.
        source: &'a SourceDescriptor,
        /// The holder's own privacy descriptor.
        privacy: &'a SourcePrivacyDescriptor,
    },
    /// The verifier.
    Verifier {
        /// The most distinct predicates that the plan may disclose; `None` for any number. The
        /// count is over what the plan declares: nothing compares it with what a holder's
        /// fragment discloses in the run.
        max_disclosed_operands: Option<usize>,
    },
}

/// Check the plan that the planner claims, and return the parameters for the run terms.
///
/// **A holder calls this before it commits to an input. The verifier calls it before it checks
/// the response.** Each builds the run terms from what its own call returned.
///
/// It checks, in this order: the descriptors match the roster one to one; a holder's own
/// descriptors are the published ones; the plan reads the private input of every holder on the
/// roster; the run routes the operators as the plan does and they read the same;
/// [`revalidate_plan`] finds the claimed plan
/// [`Bound`](PlanRevalidation::Bound) to the recomputed one; and [`ratify_envelope`] accepts what
/// the plan discloses, for every holder and for the verifier's limit.
///
/// The module docs say what this does not show.
///
/// # Errors
///
/// Those of [`plan_query`], and:
///
/// - [`SeamError::DescriptorMismatch`] if a holder is not on the roster, if its own descriptor
///   differs from the published one, or if a descriptor holds a number that is not finite.
/// - [`SeamError::PlanDiverged`] if the claimed plan is not the recomputed one.
/// - [`SeamError::PlanNotRatified`] if a disclosure policy refuses the plan.
pub fn accept_plan(
    inputs: &PlanInputs<'_>,
    claimed: &PlanCommitment,
    party: PlanParty<'_>,
) -> Result<PlanParameters, SeamError> {
    let published = match_roster(inputs)?;
    let max_disclosed_operands = match party {
        PlanParty::Holder { source, privacy } => {
            let (published_source, published_privacy) = published
                .get(source.id())
                .ok_or_else(|| mismatch(source.id(), "this holder is not on the roster"))?;
            if encode_descriptors(source, privacy)?
                != encode_descriptors(published_source, published_privacy)?
            {
                return Err(mismatch(
                    source.id(),
                    "the published descriptor is not the one this holder has",
                ));
            }
            None
        }
        PlanParty::Verifier {
            max_disclosed_operands,
        } => max_disclosed_operands,
    };

    let plan = plan_query(inputs)?;
    if let PlanRevalidation::Diverged(divergences) = revalidate_plan(claimed, &plan.commitment) {
        return Err(SeamError::PlanDiverged(divergences));
    }

    match ratify_envelope(&plan.envelope, inputs.privacy, max_disclosed_operands) {
        RatificationOutcome::Ratified => {}
        refused => return Err(SeamError::PlanNotRatified(refused)),
    }

    Ok(PlanParameters {
        plan: plan.commitment.plan_digest(),
        descriptors: descriptor_digest(&published, inputs.policy)?,
    })
}

/// The two digests that put a plan into the terms of a signed run. Only [`accept_plan`] makes
/// this value, so a party that has one has checked the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanParameters {
    plan: FieldWord,
    descriptors: FieldWord,
}

impl PlanParameters {
    /// The digest of the recomputed plan.
    pub fn plan_digest(&self) -> FieldWord {
        self.plan
    }

    /// The digest of the descriptors and the routing policy.
    pub fn descriptor_digest(&self) -> FieldWord {
        self.descriptors
    }

    /// The value for
    /// [`FederatedQuery::public_parameters`](sparq_mpc::FederatedQuery::public_parameters): the
    /// plan digest and then the descriptor digest.
    pub fn as_parameters(&self) -> [&[u8]; 2] {
        [self.plan.as_be_bytes(), self.descriptors.as_be_bytes()]
    }
}

/// The published descriptors by source id.
type Published<'a> = BTreeMap<&'a SourceId, (&'a SourceDescriptor, &'a SourcePrivacyDescriptor)>;

fn mismatch(source: &SourceId, detail: &'static str) -> SeamError {
    SeamError::DescriptorMismatch {
        phase: SeamPhase::PlanBinding,
        source_id: source.0.clone(),
        detail,
    }
}

/// Pair the descriptors, and require exactly one pair for each holder on the roster and none for
/// anyone else.
fn match_roster<'a>(inputs: &PlanInputs<'a>) -> Result<Published<'a>, SeamError> {
    let mut privacy = BTreeMap::new();
    for p in inputs.privacy {
        if privacy.insert(p.id(), p).is_some() {
            return Err(mismatch(p.id(), "two privacy descriptors for one source"));
        }
    }
    let mut published = BTreeMap::new();
    for source in inputs.sources {
        let id = source.id();
        let policy = match privacy.remove(id) {
            Some(policy) => policy,
            // A repeated source has used up its policy already.
            None if published.contains_key(id) => {
                return Err(mismatch(id, "two source descriptors for one source"));
            }
            None => return Err(mismatch(id, "no privacy descriptor for this source")),
        };
        published.insert(id, (source, policy));
    }
    if let Some(id) = privacy.keys().next() {
        return Err(mismatch(id, "no source descriptor for this source"));
    }

    let mut holders = BTreeSet::new();
    for (holder, _) in inputs.roster {
        let id = SourceId::new(holder.as_str());
        if !published.contains_key(&id) {
            return Err(mismatch(
                &id,
                "no descriptors for this holder on the roster",
            ));
        }
        if !holders.insert(holder.as_str()) {
            return Err(mismatch(&id, "this holder is on the roster twice"));
        }
    }
    if let Some(id) = published.keys().find(|id| !holders.contains(id.0.as_str())) {
        return Err(mismatch(id, "this source is not a holder on the roster"));
    }
    Ok(published)
}

/// Digest of the routing policy and of all descriptors, sorted by source id.
fn descriptor_digest(
    published: &Published<'_>,
    policy: RoutingPolicy,
) -> Result<FieldWord, SeamError> {
    // Explicit codes, so that reordering the enum changes no digest.
    let policy = match policy {
        RoutingPolicy::Default => 1,
        RoutingPolicy::Strict => 2,
    };
    let mut parts = vec![vec![policy], arity(published.len())];
    for (source, privacy) in published.values() {
        parts.extend(encode_descriptors(source, privacy)?);
    }
    Ok(digest_parts(DESCRIPTOR_DOMAIN_TAG, &parts))
}

/// The canonical encoding of one source's two descriptors, as parts for [`FieldWord::digest`].
///
/// Every list is preceded by its length and every optional value by a byte that says whether it
/// is there, so two descriptors that differ give different parts. Lists that have no order are
/// sorted. Three things are left out or normalised because they cannot change a plan:
///
/// - `authorities`, which `sparq-fedplan` derives from the predicates and classes;
/// - an explicit mark `Private`, which means the same as no mark;
/// - the sign of a zero.
///
/// The average multiplicities are the only floating-point numbers. They are encoded as the
/// big-endian bits of the `f64`. A number that is not finite is refused: a NaN has many bit
/// patterns, and neither it nor an infinity is an average of counts.
fn encode_descriptors(
    source: &SourceDescriptor,
    privacy: &SourcePrivacyDescriptor,
) -> Result<Vec<Vec<u8>>, SeamError> {
    let text = |s: &str| s.as_bytes().to_vec();
    let number = |n: u64| n.to_be_bytes().to_vec();
    let flag = |b: bool| vec![u8::from(b)];

    let mut parts = vec![
        text(&source.id().0),
        number(source.total_triples),
        flag(source.authorities_complete()),
        flag(source.char_sets_complete()),
    ];

    // The structs are taken apart field by field, so that a new field does not compile until it
    // is handled here.
    let mut predicates: Vec<&PredPartition> = source.predicates().collect();
    predicates.sort_by(|a, b| a.predicate.cmp(&b.predicate));
    parts.push(arity(predicates.len()));
    for p in predicates {
        let PredPartition {
            predicate,
            triples,
            distinct_subjects,
            distinct_objects,
        } = p;
        parts.push(text(predicate));
        parts.extend([*triples, *distinct_subjects, *distinct_objects].map(number));
    }

    let mut classes: Vec<&ClassPartition> = source.classes().collect();
    classes.sort_by(|a, b| a.class.cmp(&b.class));
    parts.push(arity(classes.len()));
    for ClassPartition { class, entities } in classes {
        parts.push(text(class));
        parts.push(number(*entities));
    }

    let mut char_sets = Vec::with_capacity(source.char_sets().len());
    for set in source.char_sets() {
        let CharSet {
            predicates,
            subjects,
            avg_multiplicity,
        } = set;
        let mut encoded = vec![number(*subjects), arity(predicates.len())];
        encoded.extend(predicates.iter().map(|p| text(p)));
        encoded.push(arity(avg_multiplicity.len()));
        for average in avg_multiplicity {
            if !average.is_finite() {
                return Err(mismatch(
                    source.id(),
                    "an average multiplicity is not a finite number",
                ));
            }
            // `-0.0 + 0.0` is `0.0`; every other number stays as it is.
            encoded.push(number((average + 0.0).to_bits()));
        }
        char_sets.push(encoded);
    }
    char_sets.sort_unstable();
    parts.push(arity(char_sets.len()));
    parts.extend(char_sets.into_iter().flatten());

    parts.push(flag(source.retrieval().is_some()));
    if let Some(retrieval) = source.retrieval() {
        let RetrievalCapability {
            vector,
            text,
            cardinality_hint,
        } = retrieval;
        parts.extend([flag(*vector), flag(*text), flag(cardinality_hint.is_some())]);
        parts.extend(cardinality_hint.map(number));
    }

    let public: Vec<&str> = privacy.public_predicates().collect();
    parts.push(text(&privacy.id().0));
    parts.push(arity(public.len()));
    parts.extend(public.into_iter().map(text));
    parts.push(flag(privacy.attestation_key_id().is_some()));
    parts.extend(privacy.attestation_key_id().map(text));
    parts.push(flag(privacy.participates().is_some()));
    parts.extend(privacy.participates().map(flag));
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_fedplan::SourceDescriptorBuilder;

    use crate::privacy::SourcePrivacyDescriptorBuilder;

    fn digest_all(
        sources: &[SourceDescriptor],
        privacy: &[SourcePrivacyDescriptor],
        policy: RoutingPolicy,
    ) -> Result<FieldWord, SeamError> {
        let roster: Vec<_> = sources
            .iter()
            .map(|s| (HolderId::new(s.id().0.clone()), HolderPublicKey([0; 32])))
            .collect();
        let inputs = PlanInputs {
            bgp: &Bgp::default(),
            operators: &[],
            run_routing: &[],
            run_private_input: "",
            sources,
            privacy,
            policy,
            roster: &roster,
        };
        descriptor_digest(&match_roster(&inputs)?, policy)
    }

    fn digest(source: SourceDescriptorBuilder, privacy: SourcePrivacyDescriptorBuilder) -> String {
        let digest = digest_all(
            &[source.build()],
            &[privacy.build()],
            RoutingPolicy::Default,
        );
        hex(&digest.unwrap())
    }

    fn hex(word: &FieldWord) -> String {
        word.as_be_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn partition(predicate: &str, counts: [u64; 3]) -> PredPartition {
        PredPartition {
            predicate: predicate.into(),
            triples: counts[0],
            distinct_subjects: counts[1],
            distinct_objects: counts[2],
        }
    }

    fn class(class: &str, entities: u64) -> ClassPartition {
        ClassPartition {
            class: class.into(),
            entities,
        }
    }

    fn char_set(predicates: &[&str], subjects: u64, averages: &[f64]) -> CharSet {
        CharSet {
            predicates: predicates.iter().map(|p| p.to_string()).collect(),
            subjects,
            avg_multiplicity: averages.to_vec(),
        }
    }

    fn retrieval(vector: bool, text: bool, cardinality_hint: Option<u64>) -> RetrievalCapability {
        RetrievalCapability {
            vector,
            text,
            cardinality_hint,
        }
    }

    fn source() -> SourceDescriptorBuilder {
        SourceDescriptor::builder(SourceId::new("a"))
            .total_triples(9)
            .predicate(partition("p", [4, 2, 3]))
            .predicate(partition("q", [5, 5, 1]))
            .class(class("C", 2))
            .class(class("D", 1))
            .char_set(char_set(&["p", "q"], 2, &[2.0, 1.0]))
            .char_set(char_set(&["q"], 3, &[0.1]))
            .retrieval(retrieval(true, false, Some(7)))
    }

    fn policy() -> SourcePrivacyDescriptorBuilder {
        SourcePrivacyDescriptor::builder(SourceId::new("a"))
            .public_predicate("p")
            .attestation_key_id("k")
            .participates(true)
    }

    /// Computed with an independent script from the documentation of the encoding.
    #[test]
    fn the_descriptor_digest_has_a_known_answer() {
        assert_eq!(
            digest(source(), policy()),
            "00f39df06bf9c91e42e6a996210ecc97bfa336dc6081506213f58340c63bd25a"
        );
    }

    #[test]
    fn the_descriptor_digest_covers_every_field() {
        let s = source;
        let p = policy;
        let bare = || SourceDescriptor::builder(SourceId::new("a"));
        let digests = [
            digest(s(), p()),
            digest(s().total_triples(8), p()),
            digest(s().predicate(partition("r", [1, 1, 1])), p()),
            digest(s().predicate(partition("p", [5, 2, 3])), p()),
            digest(s().predicate(partition("p", [4, 3, 3])), p()),
            digest(s().predicate(partition("p", [4, 2, 4])), p()),
            digest(s().class(class("E", 1)), p()),
            digest(s().class(class("C", 3)), p()),
            digest(s().char_set(char_set(&["p"], 1, &[1.0])), p()),
            // The same set twice is not the same as once.
            digest(s().char_set(char_set(&["q"], 3, &[0.1])), p()),
            digest(s().char_sets_complete(), p()),
            digest(s().authorities_complete(), p()),
            digest(s().retrieval(retrieval(false, false, Some(7))), p()),
            digest(s().retrieval(retrieval(true, true, Some(7))), p()),
            digest(s().retrieval(retrieval(true, false, Some(8))), p()),
            digest(s().retrieval(retrieval(true, false, None)), p()),
            digest(bare(), p()),
            digest(bare().retrieval(retrieval(false, false, None)), p()),
            digest(bare().char_set(char_set(&["q"], 3, &[0.1])), p()),
            digest(bare().char_set(char_set(&["r"], 3, &[0.1])), p()),
            digest(bare().char_set(char_set(&["q"], 4, &[0.1])), p()),
            digest(
                bare().char_set(char_set(&["q"], 3, &[0.1 + f64::EPSILON])),
                p(),
            ),
            digest(s(), p().public_predicate("q")),
            digest(s(), p().private_predicate("p")),
            digest(s(), p().attestation_key_id("")),
            digest(s(), p().participates(false)),
            digest(s(), SourcePrivacyDescriptor::builder(SourceId::new("a"))),
        ];
        let distinct: BTreeSet<&String> = digests.iter().collect();
        assert_eq!(distinct.len(), digests.len());

        let strict = digest_all(&[s().build()], &[p().build()], RoutingPolicy::Strict).unwrap();
        assert!(!digests.contains(&hex(&strict)));
    }

    /// Two descriptors that mean the same have one digest, however they were put together.
    #[test]
    fn the_descriptor_digest_ignores_order_and_what_has_no_meaning() {
        let shuffled = SourceDescriptor::builder(SourceId::new("a"))
            .retrieval(retrieval(true, false, Some(7)))
            .char_set(char_set(&["q"], 3, &[0.1]))
            .char_set(char_set(&["q", "p"], 2, &[1.0, 2.0]))
            .class(class("D", 1))
            .class(class("C", 2))
            .predicate(partition("q", [5, 5, 1]))
            .predicate(partition("p", [4, 2, 3]))
            .total_triples(9);
        let marked = policy().private_predicate("q");
        assert_eq!(digest(source(), policy()), digest(shuffled, marked));

        let (a, b) = (SourceId::new("a"), SourceId::new("b"));
        let sources = [&a, &b].map(|id| SourceDescriptor::builder(id.clone()).build());
        let privacy = [&a, &b].map(|id| SourcePrivacyDescriptor::deny_all(id.clone()));
        let mut reversed = (sources.clone(), privacy.clone());
        reversed.0.reverse();
        let digest = |sources: &[_], privacy: &[_]| {
            digest_all(sources, privacy, RoutingPolicy::Default).unwrap()
        };
        assert_eq!(digest(&sources, &privacy), digest(&reversed.0, &reversed.1));
    }

    #[test]
    fn numbers_that_are_not_finite_are_refused_and_zero_has_one_encoding() {
        let with = |average: f64| {
            let source = SourceDescriptor::builder(SourceId::new("a"))
                .char_set(char_set(&["p"], 1, &[average]))
                .build();
            digest_all(&[source], &[policy().build()], RoutingPolicy::Default)
        };
        for bad in [f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let refused = with(bad);
            assert!(
                matches!(&refused, Err(SeamError::DescriptorMismatch { source_id, detail, .. })
                    if source_id == "a" && detail.contains("finite")),
                "{bad}: {refused:?}"
            );
        }
        assert_eq!(with(-0.0).unwrap(), with(0.0).unwrap());
        assert_ne!(with(-1.0).unwrap(), with(1.0).unwrap());
        assert_ne!(with(f64::MIN_POSITIVE).unwrap(), with(0.0).unwrap());
    }
}
