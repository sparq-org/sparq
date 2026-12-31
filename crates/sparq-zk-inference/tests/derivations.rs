//! From facts and rules to the inputs of a circuit. That the circuits accept these inputs is
//! shown in `crates/sparq-zk-compose/tests/inference_circuits.rs`, which runs them.

use oxrdf::{vocab::xsd, BlankNode, Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_core::dict::Dict;
use sparq_reason::{materialize_owl_rl, MaterializedOwlGraph, ProofTree};
use sparq_zk::commit::{commit_triples, GraphCommitment};
use sparq_zk::field::{field_to_hex, Fr};
use sparq_zk_compose::n3::N3SubsetError;
use sparq_zk_inference::n3::{self, Rules};
use sparq_zk_inference::{encode, owl, rdfs, Error, ProgramInputs, FACTS};

const PREFIXES: &str = "@prefix : <https://example.org/> .
@prefix math: <http://www.w3.org/2000/10/swap/math#> .
@prefix log: <http://www.w3.org/2000/10/swap/log#> .
";

fn iri(name: &str) -> NamedNode {
    let (prefix, local) = name.split_once(':').unwrap();
    let namespace = match prefix {
        "rdf" => "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
        "rdfs" => "http://www.w3.org/2000/01/rdf-schema#",
        "owl" => "http://www.w3.org/2002/07/owl#",
        _ => "https://example.org/",
    };
    NamedNode::new(format!("{namespace}{local}")).unwrap()
}

/// `:name`, `_:name` or a number.
fn term(text: &str) -> Term {
    if let Some(label) = text.strip_prefix("_:") {
        BlankNode::new(label).unwrap().into()
    } else if text.contains(':') {
        iri(text).into()
    } else {
        Literal::new_typed_literal(text, xsd::INTEGER).into()
    }
}

fn triple(text: &str) -> [Term; 3] {
    let terms: Vec<Term> = text.split(' ').map(term).collect();
    terms.try_into().unwrap()
}

fn commit(facts: &[&str]) -> GraphCommitment {
    let facts: Vec<Triple> = facts
        .iter()
        .map(|fact| {
            let [s, p, o] = triple(fact);
            let Term::NamedNode(p) = p else {
                unreachable!()
            };
            Triple::new(NamedOrBlankNode::try_from(s).unwrap(), p, o)
        })
        .collect();
    commit_triples(&facts, Fr::from(7u64)).unwrap()
}

fn challenge() -> Fr {
    Fr::from(42u64)
}

/// The value of one input, as it stands in `Prover.toml`.
fn input<'a>(inputs: &'a ProgramInputs, name: &str) -> &'a str {
    let line = |line: &'a str| line.strip_prefix(name)?.strip_prefix(" = ");
    inputs
        .prover_toml
        .lines()
        .find_map(line)
        .expect("the input")
}

fn by_rdfs(facts: &[&str], conclusion: &str) -> Result<ProgramInputs, Error> {
    let graph = commit(facts);
    let proof = rdfs::explain(&graph, &triple(conclusion)).expect("it follows");
    rdfs::inputs(&graph, &proof, challenge())
}

const VEHICLES: [&str; 5] = [
    ":clio rdf:type :CompactCar",
    ":CompactCar rdfs:subClassOf :Car",
    ":Car rdfs:subClassOf :Vehicle",
    ":Vehicle rdfs:subClassOf :Thing",
    ":clio :owner :alice",
];

#[test]
fn the_smallest_circuit_with_room_is_used() {
    let fact = by_rdfs(&VEHICLES, ":clio :owner :alice").unwrap();
    assert_eq!(fact.program, "derivation_k1_n16_m4");
    assert_eq!(input(&fact, "node_count"), "1");

    let one_rule = by_rdfs(&VEHICLES, ":clio rdf:type :Car").unwrap();
    assert_eq!(one_rule.program, "derivation_k1_n16_m4");
    assert_eq!(input(&one_rule, "rule"), "[0,0,1,0]");

    let two_rules = by_rdfs(&VEHICLES, ":clio rdf:type :Vehicle").unwrap();
    assert_eq!(two_rules.program, "derivation_k1_n16_m8");
    assert_eq!(input(&two_rules, "node_count"), "5");
    assert_eq!(input(&two_rules, "counts"), "[5]");

    // Four steps, exactly as many as the small one has: the first fact is used twice.
    let names = [
        ":topic :topic :Subject",
        ":topic rdfs:subPropertyOf rdfs:domain",
    ];
    let full = by_rdfs(&names, ":topic rdf:type :Subject").unwrap();
    assert_eq!(input(&full, "node_count"), "4");
    assert_eq!(full.program, "derivation_k1_n16_m4");
}

#[test]
fn each_rule_of_rdfs_has_its_number() {
    let facts = [
        ":drives rdfs:subPropertyOf :uses",
        ":uses rdfs:subPropertyOf :knows",
        ":drives rdfs:domain :Driver",
        ":drives rdfs:range :Car",
        ":alice :drives :clio",
        ":CompactCar rdfs:subClassOf :Car",
        ":Car rdfs:subClassOf :Vehicle",
        ":twingo rdf:type :CompactCar",
    ];
    for (conclusion, rule) in [
        (":twingo rdf:type :Car", 1),
        (":alice :uses :clio", 2),
        (":alice rdf:type :Driver", 3),
        (":clio rdf:type :Car", 4),
        (":drives rdfs:subPropertyOf :knows", 5),
        (":CompactCar rdfs:subClassOf :Vehicle", 6),
    ] {
        let inputs = by_rdfs(&facts, conclusion).unwrap();
        assert_eq!(
            input(&inputs, "rule"),
            format!("[0,0,{rule},0]"),
            "{conclusion}"
        );
    }
}

#[test]
fn a_verifier_can_name_the_public_inputs() {
    let graph = commit(&VEHICLES);
    let is_car = triple(":clio rdf:type :Car");
    let proof = rdfs::explain(&graph, &is_car).unwrap();
    let inputs = rdfs::inputs(&graph, &proof, challenge()).unwrap();
    // An IRI looks the same with each salt.
    let conclusion = encode(&is_car, &Fr::from(0u64)).unwrap();
    assert_eq!(
        inputs.public_inputs,
        rdfs::public_inputs(challenge(), graph.commitment, conclusion)
    );
    assert_eq!(inputs.public_inputs.len(), 1 + 1 + 5 + 3);
    assert_eq!(inputs.public_inputs[..2], [challenge(), graph.commitment]);
    assert_eq!(inputs.public_inputs[7..], conclusion);
    let root = conclusion.map(|field| format!("{:?}", field_to_hex(&field)));
    assert_eq!(input(&inputs, "root"), format!("[{}]", root.join(",")));
}

#[test]
fn blank_nodes_have_the_labels_and_the_salt_of_the_graph() {
    let graph = commit(&["_:x rdf:type :Car", ":Car rdfs:subClassOf :Vehicle"]);
    let label = graph
        .canonical
        .triples
        .iter()
        .find_map(|t| match &t.subject {
            NamedOrBlankNode::BlankNode(node) => Some(node.clone()),
            _ => None,
        })
        .unwrap();
    let [_, a, vehicle] = triple(":x rdf:type :Vehicle");
    let conclusion = [label.into(), a, vehicle];
    let encoded = encode(&conclusion, &graph.salt).unwrap();

    let proof = rdfs::explain(&graph, &conclusion).unwrap();
    let by_schema = rdfs::inputs(&graph, &proof, challenge()).unwrap();
    assert!(by_schema.public_inputs.ends_with(&encoded));

    let rules = rules("{ ?x a :Car } => { ?x a :Vehicle } .").unwrap();
    let proof = n3::explain(&graph, &rules, &conclusion).unwrap().unwrap();
    let by_rule = n3::inputs(&graph, &rules, &proof, challenge()).unwrap();
    assert!(by_rule.public_inputs.ends_with(&encoded));
    let first_step = format!("[[{:?},", field_to_hex(&encoded[0]));
    let unused = format!("[[{:?},", field_to_hex(&Fr::from(0u64)));
    let values = input(&by_rule, "node_subst");
    assert!(values.contains(&first_step[1..]) && values.starts_with(&unused));
}

#[test]
fn the_same_rules_work_under_their_owl_names() {
    let graph = commit(&VEHICLES);
    let mut dict = Dict::default();
    let facts: Vec<_> = VEHICLES
        .iter()
        .map(|fact| triple(fact).each_ref().map(|term| dict.intern(term)))
        .collect();
    let closure = MaterializedOwlGraph::new(&mut dict, &facts);
    let conclusion = triple(":clio rdf:type :Vehicle")
        .each_ref()
        .map(|term| dict.lookup(term));
    let proof = closure.why(&dict, conclusion).unwrap();
    assert!(proof.nodes().iter().any(|node| node.rule == "cax-sco"));
    let inputs = rdfs::inputs(&graph, &proof, challenge()).unwrap();
    assert_eq!(
        inputs,
        by_rdfs(&VEHICLES, ":clio rdf:type :Vehicle").unwrap()
    );

    // The rules of OWL that no circuit knows are named.
    let transitive = [
        ":near rdf:type owl:TransitiveProperty",
        ":a :near :b",
        ":b :near :c",
    ];
    let graph = commit(&transitive);
    let mut dict = Dict::default();
    let facts: Vec<_> = transitive
        .iter()
        .map(|fact| triple(fact).each_ref().map(|term| dict.intern(term)))
        .collect();
    let closure = MaterializedOwlGraph::new(&mut dict, &facts);
    let conclusion = triple(":a :near :c")
        .each_ref()
        .map(|term| dict.lookup(term));
    let proof = closure.why(&dict, conclusion).unwrap();
    assert_eq!(
        rdfs::inputs(&graph, &proof, challenge()),
        Err(Error::UnknownRule("prp-trp".into()))
    );
}

#[test]
fn what_has_no_room_or_no_ground_is_refused() {
    let limit = |inputs: Result<ProgramInputs, Error>| match inputs {
        Err(Error::TooLarge { what, count, limit }) => (what, count, limit),
        other => panic!("{other:?}"),
    };
    // Four links need three rules in a row: 5 facts, 4 conclusions.
    let long = [&VEHICLES[..], &[":Thing rdfs:subClassOf :Entity"]].concat();
    assert_eq!(
        limit(by_rdfs(&long, ":clio rdf:type :Entity")),
        ("steps", 9, 8)
    );

    let owners: Vec<String> = (0..FACTS)
        .map(|i| format!(":car{i} :owner :alice"))
        .collect();
    let mut facts: Vec<&str> = owners.iter().map(String::as_str).collect();
    assert!(by_rdfs(&facts, ":car0 :owner :alice").is_ok());
    facts.push(":car99 :owner :alice");
    assert_eq!(
        limit(by_rdfs(&facts, ":car0 :owner :alice")),
        ("facts", 17, 16)
    );

    // A proof about another graph.
    let proof = rdfs::explain(&commit(&VEHICLES), &triple(":clio rdf:type :Car")).unwrap();
    let other = commit(&VEHICLES[1..]);
    let refused = rdfs::inputs(&other, &proof, challenge()).unwrap_err();
    assert!(
        matches!(&refused, Error::NotCommitted(fact) if fact.contains("clio")),
        "{refused}"
    );

    assert_eq!(rdfs::explain(&other, &triple(":clio rdf:type :Car")), None);
}

fn rules(text: &str) -> Result<Rules, Error> {
    Rules::parse(&format!("{PREFIXES}{text}"))
}

const RENTAL: [&str; 4] = [
    ":rental :renter :alice",
    ":alice :employer :acme",
    ":rental :dailyRate 45",
    ":rental :days 12",
];

fn by_rules(facts: &[&str], text: &str, conclusion: &str) -> Result<ProgramInputs, Error> {
    let graph = commit(facts);
    let rules = rules(text)?;
    let proof = n3::explain(&graph, &rules, &triple(conclusion))?.expect("it follows");
    n3::inputs(&graph, &rules, &proof, challenge())
}

#[test]
fn a_rule_that_joins_facts_uses_the_circuit_without_numbers() {
    let text = "{ ?x :renter ?p . ?p :employer ?firm } => { ?x :payer ?firm } .";
    let inputs = by_rules(&RENTAL, text, ":rental :payer :acme").unwrap();
    assert_eq!(inputs.program, "n3_k1_n16_r2_p2_c1_m4_v4");
    assert_eq!(input(&inputs, "node_is_leaf"), "[true,true,false,true]");
    assert_eq!(
        input(&inputs, "prem_var"),
        "[[[0,0,1],[1,0,2]],[[0,0,0],[0,0,0]]]"
    );
    assert_eq!(input(&inputs, "concl_var"), "[[[0,0,2]],[[0,0,0]]]");
    assert!(!inputs.prover_toml.contains("num_"));
    let zero = Fr::from(0u64);
    let predicate = |name| {
        let field = encode(&triple(&format!(":x {name} :y")), &zero).unwrap()[1];
        format!("[\"0\",{:?},\"0\"]", field_to_hex(&field))
    };
    let unused = format!("[{0:?},{0:?},{0:?}]", field_to_hex(&zero));
    assert_eq!(
        input(&inputs, "prem_konst"),
        format!(
            "[[{},{}],[{unused},{unused}]]",
            predicate(":renter"),
            predicate(":employer")
        )
    );

    let graph = commit(&RENTAL);
    let program = n3::PROGRAMS[0];
    let root = rules(text).unwrap().commitment(&program).unwrap();
    let conclusion = encode(&triple(":rental :payer :acme"), &graph.salt).unwrap();
    assert_eq!(
        inputs.public_inputs,
        n3::public_inputs(challenge(), graph.commitment, root, conclusion)
    );
    let [s, p, o] = conclusion;
    assert_eq!(
        inputs.public_inputs,
        [challenge(), graph.commitment, root, s, p, o]
    );
    // The unused places are part of what the author of the rules signs.
    assert_ne!(
        root,
        rules(text).unwrap().commitment(&n3::PROGRAMS[1]).unwrap()
    );
}

#[test]
fn calculations_get_the_numbers_they_need() {
    // The order in the text does not matter: the product needs both numbers.
    let text = "{ (?r ?d) math:product ?t . ?x :dailyRate ?r . ?x :days ?d } => { ?x :total ?t } .
                { ?x :total ?t . ?t math:lessThan 1000 } => { ?x a :WithinBudget } .";
    let inputs = by_rules(&RENTAL, text, ":rental rdf:type :WithinBudget").unwrap();
    assert_eq!(inputs.program, "n3_k1_n16_r2_p3_c1_m4_v4_o4");
    assert_eq!(input(&inputs, "prem_builtin"), "[[0,0,8],[0,2,0]]");
    assert_eq!(input(&inputs, "node_rule"), "[0,0,0,1]");
    assert_eq!(input(&inputs, "num_mag"), "[45,12,540,1000]");
    assert_eq!(input(&inputs, "num_neg"), "[false,false,false,false]");

    // Each calculation here waits for the one behind it.
    let backwards = "{ ?u math:greaterThan 1 . (?t 2) math:sum ?u . (?d 2) math:product ?t .
                       ?x :days ?d } => { ?x a :Long } .";
    assert!(rules(backwards).is_ok());
}

#[test]
fn each_calculation_and_comparison_is_understood() {
    let facts = [":x :a -3", ":x :b 5"];
    for (premise, holds) in [
        ("(?a ?b) math:sum 2", true),
        ("(?a ?b) math:difference -8", true),
        ("(?a ?b) math:product -15", true),
        ("?b math:greaterThan ?a", true),
        ("?a math:lessThan ?b", true),
        ("?a math:notGreaterThan ?a", true),
        ("?b math:notLessThan ?b", true),
        ("?b math:equalTo 5", true),
        ("(?a ?b) math:sum 3", false),
        ("?a math:greaterThan ?b", false),
        ("?b math:lessThan ?a", false),
        ("?b math:notGreaterThan ?a", false),
        ("?a math:notLessThan ?b", false),
        ("?a math:equalTo ?b", false),
    ] {
        let graph = commit(&facts);
        let text = format!("{{ ?x :a ?a . ?x :b ?b . {premise} }} => {{ ?x a :Good }} .");
        let rules = rules(&text).unwrap();
        let conclusion = triple(":x rdf:type :Good");
        let proof = n3::explain(&graph, &rules, &conclusion).unwrap();
        assert_eq!(proof.is_some(), holds, "{premise}");
        if let Some(proof) = proof {
            let inputs = n3::inputs(&graph, &rules, &proof, challenge()).unwrap();
            assert!(inputs.program.ends_with("_o4"), "{premise}");
        }
    }
    // The same proof under a rule that asks for something else: the inputs are not made.
    let graph = commit(&facts);
    let text = |premise| format!("{{ ?x :a ?a . ?x :b ?b . {premise} }} => {{ ?x a :Good }} .");
    let honest = rules(&text("?a math:lessThan ?b")).unwrap();
    let conclusion = triple(":x rdf:type :Good");
    let proof = n3::explain(&graph, &honest, &conclusion).unwrap().unwrap();
    for premise in [
        "?a math:greaterThan ?b",
        "?a math:greaterThan ?a",
        "?b math:lessThan ?a",
        "?a math:lessThan ?a",
        "?b math:notGreaterThan ?a",
        "?a math:notLessThan ?b",
        "?a math:equalTo ?b",
        "(?a ?b) math:sum 3",
        "(?a ?b) math:difference 8",
        "(?a ?b) math:product 15",
    ] {
        let other = rules(&text(premise)).unwrap();
        let refused = n3::inputs(&graph, &other, &proof, challenge()).unwrap_err();
        assert!(
            matches!(refused, Error::Step { .. }),
            "{premise}: {refused}"
        );
    }
}

#[test]
fn numbers_that_the_circuit_cannot_read_are_refused() {
    let text = "{ ?x :days ?d . ?d math:greaterThan 1 } => { ?x a :Long } .";
    for days in ["012", "18446744073709551616"] {
        let refused = by_rules(
            &[&format!(":rental :days {days}")],
            text,
            ":rental rdf:type :Long",
        );
        assert!(
            matches!(refused, Err(Error::Step { .. })),
            "{days}: {refused:?}"
        );
    }
    let largest = ":rental :days 18446744073709551615";
    let inputs = by_rules(&[largest], text, ":rental rdf:type :Long").unwrap();
    assert_eq!(input(&inputs, "num_mag"), "[18446744073709551615,1,0,0]");

    // A number of another type.
    let decimal = "{ ?x :days ?d .
                     ?d math:greaterThan \"1\"^^<http://www.w3.org/2001/XMLSchema#decimal> }
                   => { ?x a :Long } .";
    let refused = by_rules(&[":rental :days 12"], decimal, ":rental rdf:type :Long");
    assert!(matches!(refused, Err(Error::Step { .. })), "{refused:?}");

    // A product that is too large.
    let square = "{ ?x :days ?d . (?d ?d) math:product ?s } => { ?x :square ?s } .";
    let graph = commit(&[":rental :days 4294967296"]);
    let rules = rules(square).unwrap();
    let conclusion = triple(":rental :square 18446744073709551616");
    let proof = n3::explain(&graph, &rules, &conclusion).unwrap().unwrap();
    let refused = n3::inputs(&graph, &rules, &proof, challenge());
    assert!(matches!(refused, Err(Error::Step { .. })), "{refused:?}");
}

#[test]
fn rules_that_no_circuit_proves_are_refused() {
    let refused = |text: &str| rules(text).map(|_| ()).unwrap_err();
    let of_rules = |text: &str| match refused(text) {
        Error::Rules(why) => why,
        other => panic!("{text}: {other:?}"),
    };
    let of_subset = |text: &str| match refused(text) {
        Error::Subset(why) => why,
        other => panic!("{text}: {other:?}"),
    };
    assert!(of_rules(":a :b :c .").contains("facts"));
    assert!(of_rules("{ ?x a :A } <= { ?x a :B } .").contains("<="));
    assert!(of_rules("{ (?x) a :A } => { ?x a :B } .").contains("list"));
    assert!(of_rules("{ (?x 1 2) math:sum ?y . ?x a :A } => { ?y a :B } .").contains("two"));
    assert!(of_rules("{ ?x math:sum ?y } => { ?y a :B } .").contains("two"));
    assert!(
        !of_rules("{ ?x a :A } => ").is_empty(),
        "not a document at all"
    );

    assert_eq!(of_subset(""), N3SubsetError::EmptyRuleSet);
    assert!(matches!(
        of_subset("{ (?x 2) math:quotient ?y } => { ?y a :B } ."),
        N3SubsetError::BuiltinNotWhitelisted { .. }
    ));
    assert!(matches!(
        of_subset("{ ?x a :A . ?s log:notIncludes { ?x a :B } } => { ?x a :C } ."),
        N3SubsetError::BuiltinNotWhitelisted { .. }
    ));
    assert!(matches!(
        of_subset("{ ?x a :A } => { ?x :has _:new } ."),
        N3SubsetError::ExistentialInConclusion { .. }
    ));
    assert!(matches!(
        of_subset("{ ?x a :A } => { ?x :has ?other } ."),
        N3SubsetError::UnboundConclusionVariable { .. }
    ));
    assert!(matches!(
        of_subset("{ ?x a :A . ?y math:lessThan 3 } => { ?x a :B } ."),
        N3SubsetError::BuiltinInputNotBound { .. }
    ));
}

#[test]
fn rules_that_are_too_large_say_so() {
    let limit = |text: &str, conclusion: &str| match by_rules(&RENTAL, text, conclusion) {
        Err(Error::TooLarge { what, count, limit }) => (what, count, limit),
        other => panic!("{other:?}"),
    };
    let rule = "{ ?x :days ?d } => { ?x :length ?d } .";
    let conclusion = ":rental :length 12";
    let program = |count| by_rules(&RENTAL, &rule.repeat(count), conclusion).map(|i| i.program);
    assert_eq!(program(2), Ok("n3_k1_n16_r2_p2_c1_m4_v4"));
    assert_eq!(program(4), Ok("n3_k1_n16_r4_p3_c1_m8_v4"));
    assert_eq!(limit(&rule.repeat(5), conclusion), ("rules", 5, 4));
    // The circuits that calculate have less room for rules.
    let long = "{ ?x :days ?d . ?d math:greaterThan 1 } => { ?x a :Long } .";
    let rules = format!("{long} {}", rule.repeat(2));
    assert_eq!(limit(&rules, ":rental rdf:type :Long"), ("rules", 3, 2));
    assert_eq!(
        limit(
            "{ ?x :days ?d } => { ?x :length ?d . ?x a :Rental } .",
            conclusion
        ),
        ("patterns after an arrow", 2, 1)
    );
    assert_eq!(
        limit(
            "{ ?x :days ?d . ?x :dailyRate ?r . ?x :renter ?p . ?p :employer ?f }
             => { ?x :length ?d } .",
            conclusion
        ),
        ("patterns before an arrow", 4, 3)
    );
    assert_eq!(
        limit(
            "{ ?x ?p ?d . ?y ?q ?d . ?x :days ?d } => { ?x :length ?d } .",
            conclusion
        ),
        ("variables in a rule", 5, 4)
    );
}

#[test]
fn a_step_is_explained_even_if_the_first_match_fails() {
    // Both facts fit the first pattern, only one of them leads to the second.
    let facts = [":a :near :b", ":a :near :c", ":c :in :paris"];
    let text = "{ ?x :near ?y . ?y :in ?z } => { ?x :around ?z } .";
    let inputs = by_rules(&facts, text, ":a :around :paris").unwrap();
    assert_eq!(input(&inputs, "node_count"), "3");

    // Both facts fit both patterns, one way only gives the conclusion.
    let near = "{ ?x :near ?y . ?y :near ?z } => { ?x :around ?z } .";
    let inputs = by_rules(&[":a :near :b", ":b :near :c"], near, ":a :around :c").unwrap();
    let field = |name| {
        let [_, _, field] = encode(&triple(&format!(":x :y {name}")), &Fr::from(0u64)).unwrap();
        format!("{:?}", field_to_hex(&field))
    };
    let values = format!("[{},{},{},", field(":a"), field(":b"), field(":c"));
    assert!(input(&inputs, "node_subst").contains(&values));

    // A rule without a derivation for this conclusion.
    let graph = commit(&facts);
    let rules = rules(text).unwrap();
    assert_eq!(
        n3::explain(&graph, &rules, &triple(":b :around :paris")),
        Ok(None)
    );
}

/// Facts, the conclusion and the only rule of OWL that leads from one to the other.
const OWL: [(&str, &[&str], &str); 28] = [
    (
        "prp-dom",
        &[":drives rdfs:domain :Driver", ":alice :drives :clio"],
        ":alice rdf:type :Driver",
    ),
    (
        "prp-rng",
        &[":drives rdfs:range :Car", ":alice :drives :clio"],
        ":clio rdf:type :Car",
    ),
    (
        "prp-symp",
        &[":near rdf:type owl:SymmetricProperty", ":a :near :b"],
        ":b :near :a",
    ),
    (
        "prp-trp",
        &[
            ":in rdf:type owl:TransitiveProperty",
            ":a :in :b",
            ":b :in :c",
        ],
        ":a :in :c",
    ),
    (
        "prp-spo1",
        &[":drives rdfs:subPropertyOf :uses", ":alice :drives :clio"],
        ":alice :uses :clio",
    ),
    (
        "prp-eqp1",
        &[
            ":drives owl:equivalentProperty :steers",
            ":alice :drives :clio",
        ],
        ":alice :steers :clio",
    ),
    (
        "prp-eqp2",
        &[
            ":drives owl:equivalentProperty :steers",
            ":alice :steers :clio",
        ],
        ":alice :drives :clio",
    ),
    (
        "prp-inv1",
        &[":owns owl:inverseOf :ownedBy", ":alice :owns :clio"],
        ":clio :ownedBy :alice",
    ),
    (
        "prp-inv2",
        &[":owns owl:inverseOf :ownedBy", ":clio :ownedBy :alice"],
        ":alice :owns :clio",
    ),
    (
        "cls-svf2",
        &[
            ":Owner owl:someValuesFrom owl:Thing",
            ":Owner owl:onProperty :owns",
            ":alice :owns :clio",
        ],
        ":alice rdf:type :Owner",
    ),
    (
        "cls-hv1",
        &[
            ":French owl:hasValue :france",
            ":French owl:onProperty :from",
            ":clio rdf:type :French",
        ],
        ":clio :from :france",
    ),
    (
        "cls-hv2",
        &[
            ":French owl:hasValue :france",
            ":French owl:onProperty :from",
            ":clio :from :france",
        ],
        ":clio rdf:type :French",
    ),
    (
        "cax-sco",
        &[":Car rdfs:subClassOf :Vehicle", ":clio rdf:type :Car"],
        ":clio rdf:type :Vehicle",
    ),
    (
        "cax-eqc1",
        &[":Car owl:equivalentClass :Auto", ":clio rdf:type :Car"],
        ":clio rdf:type :Auto",
    ),
    (
        "cax-eqc2",
        &[":Car owl:equivalentClass :Auto", ":clio rdf:type :Auto"],
        ":clio rdf:type :Car",
    ),
    (
        "scm-sco",
        &[
            ":Car rdfs:subClassOf :Vehicle",
            ":Vehicle rdfs:subClassOf :Thing",
        ],
        ":Car rdfs:subClassOf :Thing",
    ),
    (
        "scm-eqc1",
        &[":Car owl:equivalentClass :Auto"],
        ":Car rdfs:subClassOf :Auto",
    ),
    (
        "scm-eqc1",
        &[":Car owl:equivalentClass :Auto"],
        ":Auto rdfs:subClassOf :Car",
    ),
    (
        "scm-eqc2",
        &[":Car rdfs:subClassOf :Auto", ":Auto rdfs:subClassOf :Car"],
        ":Car owl:equivalentClass :Auto",
    ),
    (
        "scm-spo",
        &[
            ":drives rdfs:subPropertyOf :uses",
            ":uses rdfs:subPropertyOf :knows",
        ],
        ":drives rdfs:subPropertyOf :knows",
    ),
    (
        "scm-eqp1",
        &[":drives owl:equivalentProperty :steers"],
        ":drives rdfs:subPropertyOf :steers",
    ),
    (
        "scm-eqp1",
        &[":drives owl:equivalentProperty :steers"],
        ":steers rdfs:subPropertyOf :drives",
    ),
    (
        "scm-eqp2",
        &[
            ":drives rdfs:subPropertyOf :steers",
            ":steers rdfs:subPropertyOf :drives",
        ],
        ":drives owl:equivalentProperty :steers",
    ),
    (
        "scm-dom1",
        &[
            ":drives rdfs:domain :Driver",
            ":Driver rdfs:subClassOf :Person",
        ],
        ":drives rdfs:domain :Person",
    ),
    (
        "scm-dom2",
        &[
            ":uses rdfs:domain :Person",
            ":drives rdfs:subPropertyOf :uses",
        ],
        ":drives rdfs:domain :Person",
    ),
    (
        "scm-rng1",
        &[":drives rdfs:range :Car", ":Car rdfs:subClassOf :Vehicle"],
        ":drives rdfs:range :Vehicle",
    ),
    (
        "scm-rng2",
        &[
            ":uses rdfs:range :Thing",
            ":drives rdfs:subPropertyOf :uses",
        ],
        ":drives rdfs:range :Thing",
    ),
    (
        "sym-dif",
        &[":clio owl:differentFrom :twingo"],
        ":twingo owl:differentFrom :clio",
    ),
];

fn interned(dict: &mut Dict, facts: &[&str]) -> Vec<[sparq_core::dict::Id; 3]> {
    let intern = |fact: &&str| triple(fact).each_ref().map(|term| dict.intern(term));
    facts.iter().map(intern).collect()
}

/// `why` of the reasoner that keeps the conclusions of OWL up to date.
fn why_owl(facts: &[&str], conclusion: &str) -> Option<ProofTree> {
    let mut dict = Dict::default();
    let facts = interned(&mut dict, facts);
    let closure = MaterializedOwlGraph::new(&mut dict, &facts);
    let conclusion = triple(conclusion).each_ref().map(|term| dict.lookup(term));
    closure.why(&dict, conclusion)
}

#[test]
fn each_rule_of_owl_needs_all_its_facts() {
    let names = OWL.map(|(name, _, _)| name);
    assert_eq!(names, owl::RULES.map(|(name, _)| name));
    for (name, facts, conclusion) in OWL {
        let graph = commit(facts);
        let triple = triple(conclusion);
        let proof = owl::explain(&graph, &triple).unwrap().expect(conclusion);
        let (inputs, used) = owl::inputs(&graph, &proof, challenge()).unwrap();
        assert_eq!(used, [name], "{conclusion}");
        assert_eq!(input(&inputs, "node_count"), (facts.len() + 1).to_string());

        // What the verifier expects, who has the names of the rules.
        let program = n3::Program::named(inputs.program).unwrap();
        let root = owl::rules(&used).unwrap().commitment(program).unwrap();
        let encoded = encode(&triple, &graph.salt).unwrap();
        let expected = n3::public_inputs(challenge(), graph.commitment, root, encoded);
        assert_eq!(inputs.public_inputs, expected);

        for left_out in 0..facts.len() {
            let mut fewer = facts.to_vec();
            fewer.remove(left_out);
            let proof = owl::explain(&commit(&fewer), &triple).unwrap();
            assert_eq!(proof, None, "{conclusion} from {fewer:?}");
        }
    }
}

#[test]
fn the_reasoner_agrees_with_each_rule_of_owl() {
    let mut with_a_proof = 0;
    for (name, facts, conclusion) in OWL {
        let mut dict = Dict::default();
        let mut closure = interned(&mut dict, facts);
        materialize_owl_rl(&mut dict, &mut closure);
        let expected = interned(&mut dict, &[conclusion]);
        assert!(closure.contains(&expected[0]), "{name}: {conclusion}");

        // Its own proof gives the same inputs, if it has one.
        let Some(proof) = why_owl(facts, conclusion) else {
            continue;
        };
        with_a_proof += 1;
        let graph = commit(facts);
        let ours = owl::explain(&graph, &triple(conclusion)).unwrap().unwrap();
        let (theirs, _) = owl::inputs(&graph, &proof, challenge()).expect(conclusion);
        let (ours, _) = owl::inputs(&graph, &ours, challenge()).unwrap();
        // It can take another way, with other rules: `prp-spo1` after `scm-eqp1`, say.
        assert_eq!(theirs.public_inputs[..2], ours.public_inputs[..2]);
        assert_eq!(theirs.public_inputs[3..], ours.public_inputs[3..]);
    }
    assert!(with_a_proof >= 20, "{with_a_proof}");
}

#[test]
fn a_longer_derivation_names_the_rules_that_it_needs() {
    let facts = [
        ":wheel :partOf :axle",
        ":car :hasPart :axle",
        ":partOf rdf:type owl:TransitiveProperty",
        ":partOf owl:inverseOf :hasPart",
        ":partOf rdfs:range :Whole",
        ":clio :owner :alice",
    ];
    let graph = commit(&facts);
    let conclusion = triple(":wheel :partOf :car");
    let by_owl = owl::explain(&graph, &conclusion).unwrap().unwrap();
    for proof in [by_owl, why_owl(&facts, ":wheel :partOf :car").unwrap()] {
        let (inputs, names) = owl::inputs(&graph, &proof, challenge()).unwrap();
        assert_eq!(names, ["prp-trp", "prp-inv2"]);
        assert_eq!(inputs.program, "n3_k1_n16_r4_p3_c1_m8_v4");
        // Four facts, the axle in the car, and the conclusion.
        assert_eq!(input(&inputs, "node_count"), "6");
        assert_eq!(input(&inputs, "rule_count"), "2");
    }
    let whole = triple(":car rdf:type :Whole");
    let proof = owl::explain(&graph, &whole).unwrap().unwrap();
    let (_, names) = owl::inputs(&graph, &proof, challenge()).unwrap();
    assert_eq!(names, ["prp-rng", "prp-inv2"]);
}

#[test]
fn rdfs_has_the_same_rules_under_other_names() {
    for (rdfs, name) in [
        ("rdfs2", "prp-dom"),
        ("rdfs3", "prp-rng"),
        ("rdfs5", "scm-spo"),
        ("rdfs7", "prp-spo1"),
        ("rdfs9", "cax-sco"),
        ("rdfs11", "scm-sco"),
    ] {
        let (_, facts, conclusion) = OWL.into_iter().find(|(n, _, _)| *n == name).unwrap();
        let graph = commit(facts);
        let proof = rdfs::explain(&graph, &triple(conclusion)).unwrap();
        assert_eq!(proof.nodes().last().unwrap().rule, rdfs);
        let (_, names) = owl::inputs(&graph, &proof, challenge()).unwrap();
        assert_eq!(names, [name]);
    }
}

#[test]
fn the_names_of_the_rules_say_which_rules_were_signed() {
    let root = |names: &[&str]| owl::rules(names).map(|r| r.commitment(&n3::PROGRAMS[1]).unwrap());
    let both = root(&["prp-trp", "prp-inv1"]).unwrap();
    assert_eq!(root(&["prp-inv1", "prp-trp", "prp-inv1"]).unwrap(), both);
    assert_ne!(root(&["prp-trp"]).unwrap(), both);
    assert_ne!(root(&["prp-trp", "prp-inv2"]).unwrap(), both);
    assert_eq!(
        root(&["prp-key"]),
        Err(Error::UnknownRule("prp-key".into()))
    );

    // A fact needs no rule, but the list can't be empty.
    let graph = commit(&[":a :near :b"]);
    let fact = triple(":a :near :b");
    let proof = owl::explain(&graph, &fact).unwrap().unwrap();
    let (inputs, names) = owl::inputs(&graph, &proof, challenge()).unwrap();
    assert_eq!(names, ["prp-dom"]);
    assert_eq!(input(&inputs, "node_count"), "1");
}

#[test]
fn a_proof_by_other_rules_is_no_proof_by_owl() {
    let graph = commit(&[":a :near :b"]);
    let conclusion = triple(":b :near :a");
    let by_others = |count: usize| {
        let unused = "{ ?x :far ?y } => { ?y :far ?x } . ".repeat(count);
        let rules = rules(&format!(
            "{unused} {{ ?x :near ?y }} => {{ ?y :near ?x }} ."
        ))
        .unwrap();
        let proof = n3::explain(&graph, &rules, &conclusion).unwrap().unwrap();
        owl::inputs(&graph, &proof, challenge()).map(|_| ())
    };
    // The rule has the place of a rule of OWL, and says something else.
    let refused = by_others(0).unwrap_err();
    assert!(matches!(refused, Error::Step { .. }), "{refused}");
    let last = owl::RULES.len();
    assert!(matches!(by_others(last - 1), Err(Error::Step { .. })));
    let none = Error::UnknownRule(format!("n3-rule-{last}"));
    assert_eq!(by_others(last), Err(none));

    // One rule of the document is no rule of a shorter document either.
    let conclusion = triple(":b :near :a");
    let one = rules("{ ?x :near ?y } => { ?y :near ?x } .").unwrap();
    let two = rules("{ ?x :far ?y } => { ?y :far ?x } . { ?x :near ?y } => { ?y :near ?x } .");
    let proof = n3::explain(&graph, &two.unwrap(), &conclusion).unwrap();
    assert_eq!(
        n3::inputs(&graph, &one, &proof.unwrap(), challenge()),
        Err(Error::UnknownRule("n3-rule-1".into()))
    );

    // The reasoner starts from axioms too, and no circuit has a rule without premises.
    let facts = [":clio rdf:type owl:Thing"];
    let axiom = why_owl(&facts, "owl:Thing rdf:type owl:Class").unwrap();
    assert_eq!(
        owl::inputs(&commit(&facts), &axiom, challenge()),
        Err(Error::UnknownRule("axiom-owl".into()))
    );
}
