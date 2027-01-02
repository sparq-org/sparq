//! A planner, three holders and a verifier bind a plan into a signed run (design record §9.1),
//! and each way to use another plan is refused.
#![cfg(feature = "fedplan-mpc")]

use sparq_fedplan::{Bgp, PredPartition, SourceDescriptor, SourceId, Term, TriplePattern, Var};
use sparq_fedplan_mpc::{
    accept_plan, assemble_leakage_envelope, commit_plan, plan_query, Operand, PlanCommitment,
    PlanDivergence, PlanInputs, PlanParameters, PlanParty, QueryOperator, QueryPlan,
    RatificationOutcome, RoutingPolicy, SeamError, SourcePrivacyDescriptor,
};
use sparq_mpc::{
    accept_commitments, commit_inputs, federated_routing, run_federated_signed, signed_run_terms,
    verify_signed_response, BindingError, FederatedQuery, Flatmate, Holder, HolderId,
    HolderPublicKey, HolderSigningKey, InMemorySeenChallenges, MpcError, OperatorClass,
    OperatorRouting, Routing, RunTerms, ShamirBackend, SignedFederatedResponse, VerifierChallenge,
    FEDERATED_PRIVATE_INPUT,
};

const NAMES: [&str; 3] = ["alice", "bob", "carol"];
const FACTS: [&str; 3] = ["http://ex/rent", "http://ex/city", "http://ex/landlord"];
const SALARY: &str = FEDERATED_PRIVATE_INPUT;
const BONUS: &str = "http://ex/bonus";

fn partition(predicate: &str) -> PredPartition {
    PredPartition {
        predicate: predicate.into(),
        triples: 1,
        distinct_subjects: 1,
        distinct_objects: 1,
    }
}

/// Holder `i` has one public fact about the flat, a salary and a bonus.
fn source(i: usize) -> SourceDescriptor {
    SourceDescriptor::builder(SourceId::new(NAMES[i]))
        .total_triples(3)
        .predicate(partition(FACTS[i]))
        .predicate(partition(SALARY))
        .predicate(partition(BONUS))
        .build()
}

fn privacy(name: &str) -> SourcePrivacyDescriptor {
    FACTS
        .iter()
        .fold(
            SourcePrivacyDescriptor::builder(SourceId::new(name)),
            |d, fact| d.public_predicate(*fact),
        )
        .build()
}

fn keys() -> Vec<HolderSigningKey> {
    (1..=3)
        .map(|i| HolderSigningKey::from_seed(&[i; 32]))
        .collect()
}

/// One party's own view of everything a plan is computed from.
#[derive(Clone)]
struct View {
    bgp: Bgp,
    operators: Vec<QueryOperator>,
    run_routing: Vec<OperatorRouting>,
    sources: Vec<SourceDescriptor>,
    privacy: Vec<SourcePrivacyDescriptor>,
    policy: RoutingPolicy,
    roster: Vec<(HolderId, HolderPublicKey)>,
}

impl View {
    /// The view that every honest party has.
    fn agreed() -> Self {
        let var = |name: &str| Term::Var(Var::new(name));
        let mut patterns: Vec<_> = FACTS
            .iter()
            .map(|fact| TriplePattern::new(var("flat"), Term::Iri((*fact).into()), var(fact)))
            .collect();
        for private in [SALARY, BONUS] {
            patterns.push(TriplePattern::new(
                var("p"),
                Term::Iri(private.into()),
                var(private),
            ));
        }
        let facts = FACTS.map(|p| Operand::GlobalIri {
            predicate: p.into(),
        });
        let salary = || vec![Operand::Predicate(SALARY.into())];
        View {
            bgp: Bgp::new(patterns),
            operators: vec![
                QueryOperator::new(
                    "membership-join (global-IRI key-on-key)",
                    OperatorClass::EqualityJoin,
                    facts.to_vec(),
                ),
                QueryOperator::new(
                    "salary-cumulative-sum",
                    OperatorClass::LinearAggregate,
                    salary(),
                ),
                QueryOperator::new(
                    "salary-threshold (> 100000)",
                    OperatorClass::Comparison,
                    salary(),
                ),
            ],
            run_routing: federated_routing(100_000),
            sources: (0..3).map(source).collect(),
            privacy: NAMES.map(privacy).to_vec(),
            policy: RoutingPolicy::Default,
            roster: NAMES
                .iter()
                .zip(keys())
                .map(|(name, key)| (HolderId::new(*name), key.public_key()))
                .collect(),
        }
    }

    fn inputs(&self) -> PlanInputs<'_> {
        PlanInputs {
            bgp: &self.bgp,
            operators: &self.operators,
            run_routing: &self.run_routing,
            run_private_input: FEDERATED_PRIVATE_INPUT,
            sources: &self.sources,
            privacy: &self.privacy,
            policy: self.policy,
            roster: &self.roster,
        }
    }

    fn plan(&self) -> QueryPlan {
        plan_query(&self.inputs()).unwrap()
    }

    /// Holder `i` checks the claim against this view and its own two descriptors.
    fn accept_as_holder(
        &self,
        i: usize,
        claimed: &PlanCommitment,
    ) -> Result<PlanParameters, SeamError> {
        let party = PlanParty::Holder {
            source: &source(i),
            privacy: &privacy(NAMES[i]),
        };
        accept_plan(&self.inputs(), claimed, party)
    }

    fn accept_as_verifier(&self, claimed: &PlanCommitment) -> Result<PlanParameters, SeamError> {
        let party = PlanParty::Verifier {
            max_disclosed_operands: Some(3),
        };
        accept_plan(&self.inputs(), claimed, party)
    }

    fn terms(&self, parameters: &PlanParameters) -> RunTerms {
        let parameters = parameters.as_parameters();
        signed_run_terms(&query(&parameters), challenge(), self.roster.clone()).unwrap()
    }
}

fn challenge() -> VerifierChallenge {
    let mut word = [0u8; 32];
    word[31] = 7;
    VerifierChallenge::from_word(sparq_mpc::FieldWord::from_be_bytes(word))
}

fn query<'a>(public_parameters: &'a [&'a [u8]]) -> FederatedQuery<'a> {
    FederatedQuery {
        join_var: oxrdf::Variable::new_unchecked("flat"),
        federated_query: "SELECT * WHERE { ?flat <http://ex/rent> ?rent ; <http://ex/city> ?city \
                          ; <http://ex/landlord> ?landlord }",
        threshold: 100_000,
        public_parameters,
    }
}

fn run(parameters: &PlanParameters) -> SignedFederatedResponse {
    let fragments = [
        "SELECT ?flat ?rent WHERE { ?flat <http://ex/rent> ?rent }",
        "SELECT ?flat ?city WHERE { ?flat <http://ex/city> ?city }",
        "SELECT ?flat ?landlord WHERE { ?flat <http://ex/landlord> ?landlord }",
    ];
    let flatmates: Vec<_> = (0..3)
        .map(|i| Flatmate {
            holder: Holder::from_rdf(
                NAMES[i],
                &format!(
                    "<http://ex/flat> <{}> \"x\" . <http://ex/me> <{SALARY}> 40000 .",
                    FACTS[i]
                ),
                "turtle",
            )
            .unwrap(),
            disclosed_fragment: fragments[i],
            issuer_key: "did:example:hr#1".into(),
        })
        .collect();
    let backend = ShamirBackend::new(3).unwrap();
    let parameters = parameters.as_parameters();
    run_federated_signed(
        &backend,
        &flatmates,
        &query(&parameters),
        challenge(),
        &keys(),
    )
    .unwrap()
}

/// The verifier's check of a response with the parameters it accepted.
fn verify(
    verifier: &View,
    parameters: &PlanParameters,
    signed: &SignedFederatedResponse,
) -> Result<(), MpcError> {
    let terms = verifier.terms(parameters);
    let parameters = parameters.as_parameters();
    verify_signed_response(
        &signed.response,
        &signed.outcome,
        &query(&parameters),
        &terms,
        &mut InMemorySeenChallenges::new(),
    )
}

/// Each holder commits under its own terms, and the first one looks at all commitments. Nothing
/// has been shared at this point: `accept_commitments` is the last step before that.
fn exchange_commitments(terms: &[RunTerms; 3]) -> Result<(), BindingError> {
    let keys = keys();
    let (commitments, openings): (Vec<_>, Vec<_>) = (0..3)
        .map(|i| commit_inputs(&terms[i], &HolderId::new(NAMES[i]), &keys[i], &[40_000]).unwrap())
        .unzip();
    accept_commitments(&terms[0], &commitments, &openings[0], &keys[0]).map(drop)
}

#[test]
fn planner_holders_and_verifier_agree_on_one_plan() {
    let view = View::agreed();
    let plan = view.plan();
    let accepted = [0, 1, 2].map(|i| view.accept_as_holder(i, &plan.commitment).unwrap());
    exchange_commitments(&accepted.map(|p| view.terms(&p))).unwrap();

    let signed = run(&accepted[0]);
    // The pipeline takes no plan, so check that this plan describes what it did.
    assert_eq!(signed.response.routing, plan.routing.routing);

    // The verifier's lists have another order, and that does not matter.
    let mut verifier = view.clone();
    verifier.sources.reverse();
    verifier.privacy.rotate_left(1);
    verifier.roster.reverse();
    let parameters = verifier.accept_as_verifier(&plan.commitment).unwrap();
    verify(&verifier, &parameters, &signed).unwrap();
    assert!(signed.response.verdict());

    // A verifier that ignores the plan does not accept a run that has one.
    let terms = signed_run_terms(&query(&[]), challenge(), view.roster.clone()).unwrap();
    let unplanned = verify_signed_response(
        &signed.response,
        &signed.outcome,
        &query(&[]),
        &terms,
        &mut InMemorySeenChallenges::new(),
    );
    assert!(unplanned.is_err());
}

/// What a planner claims when it runs the phases itself and changes something in between.
fn claim(change: impl FnOnce(&mut QueryPlan, &mut Vec<QueryOperator>)) -> PlanCommitment {
    let view = View::agreed();
    let mut plan = view.plan();
    let mut operators = view.operators;
    change(&mut plan, &mut operators);
    let envelope = assemble_leakage_envelope(&plan.routing, &operators, &plan.selected).unwrap();
    commit_plan(&plan.selected, &operators, &plan.routing, &envelope).unwrap()
}

/// Every party refuses a claimed plan that is not the one it computes, and learns what differs.
#[test]
fn a_claimed_plan_that_is_not_the_recomputed_one_is_refused() {
    type Named = fn(&PlanDivergence) -> bool;
    let claims: [(PlanCommitment, Named); 5] = [
        // Bob is left out of the salary pattern, although his descriptor makes him a candidate.
        (
            claim(|plan, _| {
                plan.selected.per_pattern[3]
                    .candidates
                    .retain(|c| c.source_id.0 != "bob");
            }),
            |d| matches!(d, PlanDivergence::SourceAdded { pattern: 3, source_id } if source_id == "bob"),
        ),
        // Bob is left out completely.
        (
            claim(|plan, _| {
                for pattern in &mut plan.selected.per_pattern {
                    pattern.candidates.retain(|c| c.source_id.0 != "bob");
                }
            }),
            |d| matches!(d, PlanDivergence::ParticipationChanged { added, .. } if added == &["bob"]),
        ),
        // The sum runs as another class.
        (
            claim(|plan, operators| {
                operators[1].class = OperatorClass::Comparison;
                plan.routing.routing[1].routing = Routing::Hidden(OperatorClass::Comparison);
            }),
            |d| matches!(d, PlanDivergence::OperatorClassChanged { index: 1, .. }),
        ),
        // The sum is disclosed.
        (
            claim(|plan, _| plan.routing.routing[1].routing = Routing::Disclosed),
            |d| matches!(d, PlanDivergence::OperatorRerouted { index: 1, .. }),
        ),
        // The hidden sum is over the bonus.
        (
            claim(|_, operators| operators[1].operands = vec![Operand::Predicate(BONUS.into())]),
            |d| {
                matches!(d, PlanDivergence::HiddenOperandsChanged { index: 1, claimed, observed, .. }
                    if claimed == &[BONUS] && observed == &[SALARY])
            },
        ),
    ];
    let view = View::agreed();
    assert!(view.accept_as_holder(0, &claim(|_, _| {})).is_ok());
    for (n, (claimed, named)) in claims.iter().enumerate() {
        let refusals = [
            view.accept_as_holder(0, claimed),
            view.accept_as_holder(1, claimed),
            view.accept_as_holder(2, claimed),
            view.accept_as_verifier(claimed),
        ];
        for refusal in refusals {
            match refusal {
                Err(SeamError::PlanDiverged(found)) => {
                    assert!(found.iter().any(named), "claim {n}: {found:?}");
                }
                other => panic!("claim {n}: {other:?}"),
            }
        }
    }
}

/// The planner shows each holder another set of descriptors, and a plan that fits it. Each one
/// accepts, but not the others' commitments.
#[test]
fn holders_with_different_plans_refuse_each_other_before_sharing() {
    let agreed = View::agreed();
    // Carol's published source descriptor says that she has no bonus, so the plan does not ask
    // her for it.
    let mut without_bonus = agreed.clone();
    without_bonus.sources[2] = SourceDescriptor::builder(SourceId::new("carol"))
        .total_triples(2)
        .predicate(partition(FACTS[2]))
        .predicate(partition(SALARY))
        .build();
    // Only a count changed, so both plans are the same and only the descriptor digest differs.
    let mut other_count = agreed.clone();
    other_count.sources[2].total_triples += 1;
    // The same plan again, under a policy that would hide a fact that is not marked public.
    let mut strict = agreed.clone();
    strict.policy = RoutingPolicy::Strict;

    let plan = agreed.plan().commitment;
    let accepted = agreed.accept_as_holder(0, &plan).unwrap();
    for (other, same_plan) in [
        (&without_bonus, false),
        (&other_count, true),
        (&strict, true),
    ] {
        let others_plan = other.plan().commitment;
        assert_eq!(others_plan == plan, same_plan);
        let others = other.accept_as_holder(1, &others_plan).unwrap();
        assert_eq!(others.plan_digest() == accepted.plan_digest(), same_plan);
        assert_ne!(others.descriptor_digest(), accepted.descriptor_digest());

        let terms = [
            agreed.terms(&accepted),
            other.terms(&others),
            agreed.terms(&accepted),
        ];
        assert_eq!(
            exchange_commitments(&terms),
            Err(BindingError::BadSignature {
                holder: HolderId::new("bob"),
                what: "input commitment",
            })
        );
    }

    // Carol has the descriptor that was replaced, so she refuses at once.
    for changed in [&without_bonus, &other_count] {
        let refused = changed.accept_as_holder(2, &changed.plan().commitment);
        assert!(
            matches!(&refused, Err(SeamError::DescriptorMismatch { source_id, detail, .. })
                if source_id == "carol" && detail.contains("not the one this holder has")),
            "{refused:?}"
        );
    }
}

/// A planner cannot widen what a holder discloses by changing its published policy, and a
/// holder that is not on the roster accepts nothing.
#[test]
fn a_holder_refuses_a_changed_policy_and_a_foreign_roster() {
    let mut widened = View::agreed();
    widened.privacy[1] = SourcePrivacyDescriptor::builder(SourceId::new("bob"))
        .public_predicate(FACTS[0])
        .public_predicate(FACTS[1])
        .public_predicate(FACTS[2])
        .public_predicate(SALARY)
        .build();
    let claimed = widened.plan().commitment;
    assert!(widened.accept_as_holder(0, &claimed).is_ok());
    assert!(matches!(
        widened.accept_as_holder(1, &claimed),
        Err(SeamError::DescriptorMismatch { source_id, .. }) if source_id == "bob"
    ));

    let mut without_bob = View::agreed();
    without_bob.sources.remove(1);
    without_bob.privacy.remove(1);
    without_bob.roster.remove(1);
    let claimed = without_bob.plan().commitment;
    assert!(without_bob.accept_as_holder(0, &claimed).is_ok());
    assert!(matches!(
        without_bob.accept_as_holder(1, &claimed),
        Err(SeamError::DescriptorMismatch { source_id, detail, .. })
            if source_id == "bob" && detail.contains("not on the roster")
    ));
}

#[test]
fn descriptors_must_match_the_roster_one_to_one() {
    let agreed = View::agreed();
    let claimed = agreed.plan().commitment;
    type Change = fn(&mut View);
    let changes: [(Change, &str, &str); 9] = [
        (
            |v| drop(v.sources.pop()),
            "carol",
            "no source descriptor for this source",
        ),
        (
            |v| drop(v.privacy.pop()),
            "carol",
            "no privacy descriptor for this source",
        ),
        (
            |v| {
                v.sources.pop();
                v.privacy.pop();
            },
            "carol",
            "no descriptors for this holder",
        ),
        (
            |v| drop(v.roster.pop()),
            "carol",
            "not a holder on the roster",
        ),
        (
            |v| {
                v.sources
                    .push(SourceDescriptor::builder(SourceId::new("dave")).build());
                v.privacy.push(privacy("dave"));
            },
            "dave",
            "not a holder on the roster",
        ),
        (
            |v| v.privacy.push(privacy("dave")),
            "dave",
            "no source descriptor for this source",
        ),
        (
            |v| v.sources.push(source(0)),
            "alice",
            "two source descriptors",
        ),
        (
            |v| v.privacy.push(privacy("alice")),
            "alice",
            "two privacy descriptors",
        ),
        (
            |v| v.roster.push(v.roster[0].clone()),
            "alice",
            "on the roster twice",
        ),
    ];
    for (change, source, reason) in changes {
        let mut view = agreed.clone();
        change(&mut view);
        let refusals = [
            plan_query(&view.inputs()).map(drop),
            view.accept_as_holder(1, &claimed).map(drop),
            view.accept_as_verifier(&claimed).map(drop),
        ];
        for refusal in refusals {
            assert!(
                matches!(&refusal, Err(SeamError::DescriptorMismatch { source_id, detail, .. })
                    if source_id == source && detail.contains(reason)),
                "{source} / {reason}: {refusal:?}"
            );
        }
    }
}

/// The plan is the recomputed one and everybody agrees on it, but it discloses a fact that Bob
/// has not marked public, or more than the verifier allows.
#[test]
fn a_plan_that_a_disclosure_policy_forbids_is_refused() {
    let mut view = View::agreed();
    let own = SourcePrivacyDescriptor::builder(SourceId::new("bob"))
        .public_predicate(FACTS[1])
        .public_predicate(FACTS[2])
        .build();
    view.privacy[1] = own.clone();
    let claimed = view.plan().commitment;
    let as_bob = PlanParty::Holder {
        source: &source(1),
        privacy: &own,
    };
    for refusal in [
        accept_plan(&view.inputs(), &claimed, as_bob),
        view.accept_as_holder(0, &claimed),
        view.accept_as_verifier(&claimed),
    ] {
        assert!(
            matches!(&refusal, Err(SeamError::PlanNotRatified(RatificationOutcome::HolderRejected {
                source_id, predicate, .. })) if source_id == "bob" && predicate == FACTS[0]),
            "{refusal:?}"
        );
    }

    // Under the strict policy the plan hides the join, and the same mark forbids nothing. But
    // the pipeline discloses it all the same, so the plan does not describe the run.
    view.policy = RoutingPolicy::Strict;
    for refusal in [
        plan_query(&view.inputs()).map(drop),
        accept_plan(&view.inputs(), &claimed, as_bob).map(drop),
        view.accept_as_verifier(&claimed).map(drop),
    ] {
        assert_eq!(refusal, Err(SeamError::RunRoutedDifferently { index: 0 }));
    }

    let view = View::agreed();
    let claimed = view.plan().commitment;
    let limit = |max_disclosed_operands| {
        let party = PlanParty::Verifier {
            max_disclosed_operands,
        };
        accept_plan(&view.inputs(), &claimed, party)
    };
    assert!(limit(None).is_ok() && limit(Some(3)).is_ok());
    assert!(matches!(
        limit(Some(2)),
        Err(SeamError::PlanNotRatified(
            RatificationOutcome::VerifierRejected {
                disclosed: 3,
                budget: 2,
                ..
            }
        ))
    ));
}

/// The parties accept only a plan that says what the run does with every operator.
#[test]
fn a_plan_that_does_not_describe_the_run_is_refused() {
    type Change = fn(&mut View);
    let changes: [(Change, usize); 10] = [
        (|v| v.run_routing[1].routing = Routing::Disclosed, 1),
        (
            |v| v.run_routing[1].routing = Routing::Hidden(OperatorClass::Comparison),
            1,
        ),
        // The query asks for another threshold than the operators say.
        (|v| v.run_routing = federated_routing(100_001), 2),
        (|v| drop(v.run_routing.pop()), 2),
        (|v| drop(v.operators.pop()), 2),
        // The run sums the salaries, whatever the operators say.
        (
            |v| {
                for hidden in &mut v.operators[1..] {
                    hidden.operands = vec![Operand::Predicate(BONUS.into())];
                }
            },
            1,
        ),
        (
            |v| {
                let bonus = Operand::Predicate(BONUS.into());
                v.operators[2].operands.push(bonus);
            },
            2,
        ),
        (|v| v.operators[1].operands.clear(), 1),
        // A plan cannot leave out what the join discloses.
        (|v| v.operators[0].operands.clear(), 0),
        // The run does not disclose a salary, whatever the holders allow.
        (
            |v| {
                v.operators[0].operands.push(Operand::GlobalIri {
                    predicate: SALARY.into(),
                });
            },
            0,
        ),
    ];
    let claimed = View::agreed().plan().commitment;
    for (n, (change, index)) in changes.into_iter().enumerate() {
        let mut view = View::agreed();
        change(&mut view);
        for refusal in [
            view.accept_as_holder(0, &claimed),
            view.accept_as_verifier(&claimed),
        ] {
            assert_eq!(
                refusal,
                Err(SeamError::RunRoutedDifferently { index }),
                "change {n}"
            );
        }
    }
}

/// The run sums the salary of every holder on the roster. Carol is on the plan for another
/// pattern, but her descriptor lists no salary, so the plan is about two salaries only.
#[test]
fn a_holder_whose_private_input_is_not_on_the_plan_is_refused() {
    let mut view = View::agreed();
    let own = SourceDescriptor::builder(SourceId::new("carol"))
        .total_triples(1)
        .predicate(partition(FACTS[2]))
        .build();
    view.sources[2] = own.clone();
    let claimed = View::agreed().plan().commitment;
    let as_carol = PlanParty::Holder {
        source: &own,
        privacy: &privacy("carol"),
    };
    for refusal in [
        plan_query(&view.inputs()).map(drop),
        accept_plan(&view.inputs(), &claimed, as_carol).map(drop),
        view.accept_as_holder(0, &claimed).map(drop),
        view.accept_as_verifier(&claimed).map(drop),
    ] {
        assert!(
            matches!(&refusal, Err(SeamError::DescriptorMismatch { source_id, detail, .. })
                if source_id == "carol" && detail.contains("the plan does not")),
            "{refusal:?}"
        );
    }
}

/// The run sums the input of every holder on the roster, so all of them must be on the plan.
#[test]
fn a_holder_on_the_roster_that_the_plan_leaves_out_is_refused() {
    let mut view = View::agreed();
    let own = SourcePrivacyDescriptor::builder(SourceId::new("bob"))
        .public_predicate(FACTS[0])
        .public_predicate(FACTS[1])
        .public_predicate(FACTS[2])
        .participates(false)
        .build();
    view.privacy[1] = own.clone();
    let claimed = View::agreed().plan().commitment;
    let as_bob = PlanParty::Holder {
        source: &source(1),
        privacy: &own,
    };
    for refusal in [
        plan_query(&view.inputs()).map(drop),
        accept_plan(&view.inputs(), &claimed, as_bob).map(drop),
        view.accept_as_holder(0, &claimed).map(drop),
        view.accept_as_verifier(&claimed).map(drop),
    ] {
        assert!(
            matches!(&refusal, Err(SeamError::DescriptorMismatch { source_id, detail, .. })
                if source_id == "bob" && detail.contains("the plan does not")),
            "{refusal:?}"
        );
    }
}

/// The order of the two public parameters is part of the format.
#[test]
fn the_plan_digest_comes_before_the_descriptor_digest() {
    let view = View::agreed();
    let commitment = view.plan().commitment;
    let accepted = view.accept_as_verifier(&commitment).unwrap();
    assert_eq!(accepted.plan_digest(), commitment.plan_digest());
    assert_ne!(accepted.plan_digest(), accepted.descriptor_digest());
    assert_eq!(
        accepted.as_parameters(),
        [
            commitment.plan_digest().as_be_bytes().as_slice(),
            accepted.descriptor_digest().as_be_bytes().as_slice()
        ]
    );
}

/// The verifier builds the terms from its own view, so a response that was signed under another
/// policy, descriptor or plan does not verify.
#[test]
fn a_verifier_with_another_view_rejects_the_response() {
    let agreed = View::agreed();
    let plan = agreed.plan().commitment;
    let signed = run(&agreed.accept_as_holder(0, &plan).unwrap());

    let mut strict = agreed.clone();
    strict.policy = RoutingPolicy::Strict;
    let mut other_descriptor = agreed.clone();
    other_descriptor.sources[0].total_triples += 1;
    let mut other_operand = agreed.clone();
    other_operand.operators[0].operands.pop();
    for (n, view) in [strict, other_descriptor, other_operand].iter().enumerate() {
        let parameters = view.accept_as_verifier(&view.plan().commitment).unwrap();
        let verified = verify(view, &parameters, &signed);
        assert!(
            matches!(&verified, Err(MpcError::Protocol(m)) if m.contains("signature")),
            "view {n}: {verified:?}"
        );
    }
    let parameters = agreed.accept_as_verifier(&plan).unwrap();
    verify(&agreed, &parameters, &signed).unwrap();
}

/// An operator over a predicate that no pattern asks for could skip the policy of a holder that
/// is not on the plan. `require_operands_in` refuses it.
#[test]
fn an_operand_outside_the_bgp_is_refused() {
    let mut view = View::agreed();
    view.bgp.patterns.truncate(3);
    assert!(matches!(
        plan_query(&view.inputs()),
        Err(SeamError::OperandOutsideBgp { predicate, .. }) if predicate == SALARY
    ));
}

/// The refusals do not repeat the predicates of the query in their message.
#[test]
fn refusal_messages_do_not_name_hidden_predicates() {
    let claimed = claim(|_, ops| ops[1].operands = vec![Operand::Predicate(BONUS.into())]);
    let refused = View::agreed().accept_as_holder(0, &claimed).unwrap_err();
    let message = refused.to_string();
    assert!(message.contains("1 place"), "{message}");
    assert!(!message.contains("salary") && !message.contains("bonus"));
}

#[test]
fn assemble_signed_inputs() {
    use sparq_fedplan_mpc::plan_inputs::InputPolicy;
    use sparq_mpc::{ValidityWindow, WORD_BYTES};
    let view = View::agreed();
    let plan = view.plan();
    let parameters = view.accept_as_verifier(&plan.commitment).unwrap();
    let mut signed = run(&view.accept_as_holder(0, &plan.commitment).unwrap());
    signed.outcome.commitments.reverse();
    let mut seen = InMemorySeenChallenges::new();
    let issuer = HolderSigningKey::generate();
    let terms = view.terms(&parameters);
    let endorsements = signed
        .openings
        .iter()
        .map(|opening| {
            let signature = sparq_mpc::signed_outcome::issuer::endorse(
                &terms,
                opening.holder(),
                40_000,
                *opening.nonce(),
                &issuer,
            )
            .unwrap();
            (opening.holder().clone(), signature)
        })
        .collect();
    let policy = InputPolicy::for_plan(
        &view.inputs(),
        &plan.commitment,
        Some(3),
        challenge(),
        ValidityWindow::new(10, 20).unwrap(),
        NAMES
            .map(|name| {
                (
                    HolderId::new(name),
                    ("did:example:hr#1".into(), issuer.public_key()),
                )
            })
            .into_iter()
            .collect(),
    )
    .unwrap();
    assert_eq!(policy.parameters(), parameters);
    let statement = policy
        .assemble(
            &query(&parameters.as_parameters()),
            &signed.response,
            (&signed.outcome, &endorsements),
            15,
            &mut seen,
        )
        .unwrap();
    assert_eq!(seen.len(), 1);
    let expected = sparq_mpc::FederatedStatement::new(
        challenge(),
        *terms.query(),
        sparq_mpc::key_set_digest(&["did:example:hr#1".into()]),
        ValidityWindow::new(10, 20).unwrap(),
        signed
            .outcome
            .commitments
            .iter()
            .map(|c| {
                sparq_mpc::HolderSegment::new(
                    c.holder.clone(),
                    vec![c.commitment],
                    Vec::new(),
                    0,
                    vec![true],
                )
                .unwrap()
            })
            .collect(),
    )
    .unwrap();
    statement
        .bind_public_inputs(&expected.reconstruct_public_inputs())
        .unwrap();
    let bytes = statement.reconstruct_public_inputs();
    assert_eq!(
        &bytes[WORD_BYTES..2 * WORD_BYTES],
        view.terms(&parameters).query().as_be_bytes()
    );
    assert_eq!(statement.holders().len(), NAMES.len());
    for (segment, name) in statement.holders().iter().zip(NAMES) {
        let holder = HolderId::new(name);
        assert_eq!(segment.holder(), &holder);
        let signed = signed
            .outcome
            .commitments
            .iter()
            .find(|c| c.holder == holder)
            .unwrap();
        assert_eq!(segment.commitments(), &[signed.commitment]);
        assert_eq!(segment.attribution(), &[true]);
        assert!(segment.rows().is_empty());
    }
}
