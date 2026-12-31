//! Direct-Semantics entailment on the OWL 2 DL reasoner (`owl2dl::entails`): one entailed and
//! one non-entailed conclusion per axiom kind, blank nodes of the conclusion, the shapes that
//! get no verdict, and a comparison with every interpretation over a small domain.

use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use sparq_reason_dl::owl2dl::model::{Axiom, ClassExpression as C, Individual, ObjectProperty};
use sparq_reason_dl::owl2dl::{
    entails, extract, Budget, Entailment, EntailmentUnknown, Ontology, UnknownReason,
};
use std::collections::BTreeMap;

const PRE: &str = r#"
    @prefix : <http://ex/> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
"#;

/// The entities of the tests, declared in every premise.
const DECLS: &str = r#"
    :A a owl:Class . :B a owl:Class . :C a owl:Class .
    :p a owl:ObjectProperty . :q a owl:ObjectProperty . :r a owl:ObjectProperty .
    :d a owl:DatatypeProperty . :e a owl:DatatypeProperty .
"#;

fn read(dict: &mut Dict, body: &str) -> Vec<[Id; 3]> {
    let (d, ts) = Graph::parse_to_triples(&format!("{PRE}{body}"), "turtle").expect("parse");
    ts.iter()
        .map(|t| t.map(|id| dict.intern(&d.term(id))))
        .collect()
}

fn entail(premise: &str, conclusion: &str) -> Entailment {
    let mut dict = Dict::new();
    let premise = read(&mut dict, &format!("{DECLS}{premise}"));
    let conclusion = read(&mut dict, conclusion);
    entails(&mut dict, &premise, &conclusion, Budget::default())
}

fn unencoded(premise: &str, conclusion: &str) {
    let e = entail(premise, conclusion);
    assert!(
        matches!(e, Entailment::Unknown(EntailmentUnknown::Unencoded(_))),
        "{premise} |= {conclusion}: {e:?}"
    );
}

/// `(premise, conclusion it entails, conclusion it does not entail)`.
const CASES: &[(&str, &str, &str)] = &[
    // SubClassOf, with constructs outside ALCH on both sides.
    (
        ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:minCardinality 2 ] .",
        ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:minCardinality 1 ] .",
        ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:minCardinality 3 ] .",
    ),
    // EquivalentClasses.
    (
        ":A rdfs:subClassOf :B . :B rdfs:subClassOf :C . :C rdfs:subClassOf :A . :q rdfs:range :A .",
        ":A owl:equivalentClass :C .",
        ":A owl:equivalentClass [ a owl:Restriction ; owl:onProperty :q ; owl:someValuesFrom :A ] .",
    ),
    // DisjointClasses, AllDisjointClasses.
    (
        ":A owl:disjointWith :B . :C rdfs:subClassOf :B .",
        ":A owl:disjointWith :C .",
        "[ a owl:AllDisjointClasses ; owl:members ( :A :B :C ) ] .",
    ),
    // DisjointUnion.
    (
        ":A owl:equivalentClass [ a owl:Class ; owl:unionOf ( :B :C ) ] . :B owl:disjointWith :C .",
        ":A owl:disjointUnionOf ( :B :C ) .",
        ":B owl:disjointUnionOf ( :A :C ) .",
    ),
    (
        ":A owl:equivalentClass [ a owl:Class ; owl:unionOf ( :B :C ) ] .",
        ":B rdfs:subClassOf :A .",
        ":A owl:disjointUnionOf ( :B :C ) .",
    ),
    // SubObjectPropertyOf, plain and with a chain.
    (
        ":p rdfs:subPropertyOf :q . :q rdfs:subPropertyOf :r .",
        ":p rdfs:subPropertyOf :r .",
        ":r rdfs:subPropertyOf :p .",
    ),
    (
        ":p rdfs:subPropertyOf :r . :q rdfs:subPropertyOf :r . :r a owl:TransitiveProperty .",
        ":r owl:propertyChainAxiom ( :p :q :p :q ) .",
        ":q owl:propertyChainAxiom ( :p :p ) .",
    ),
    // EquivalentObjectProperties.
    (
        ":p rdfs:subPropertyOf :q . :q rdfs:subPropertyOf :p .",
        ":p owl:equivalentProperty :q .",
        ":p owl:equivalentProperty :r .",
    ),
    // DisjointObjectProperties.
    (
        ":p owl:propertyDisjointWith :q . :r rdfs:subPropertyOf :q .",
        ":p owl:propertyDisjointWith :r .",
        ":q owl:propertyDisjointWith :r .",
    ),
    // InverseObjectProperties: both directions are needed.
    (
        ":p owl:inverseOf :q . :q owl:equivalentProperty :r .",
        ":r owl:inverseOf :p .",
        ":r owl:inverseOf :q .",
    ),
    (
        ":p rdfs:subPropertyOf [ owl:inverseOf :q ] .",
        "[ owl:inverseOf :p ] rdfs:subPropertyOf :q .",
        ":p owl:inverseOf :q .",
    ),
    // Domain and range.
    (
        ":p owl:inverseOf :q . :q rdfs:range :A . :A rdfs:subClassOf :B .",
        ":p rdfs:domain :B .",
        ":p rdfs:range :B .",
    ),
    (
        ":p rdfs:range :A . :q rdfs:subPropertyOf :p .",
        ":q rdfs:range :A .",
        ":q rdfs:domain :A .",
    ),
    // Functional and inverse functional.
    (
        "owl:Thing rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:maxCardinality 1 ] .",
        ":p a owl:FunctionalProperty .",
        ":p a owl:InverseFunctionalProperty .",
    ),
    (
        ":p owl:inverseOf :q . :q a owl:FunctionalProperty .",
        ":p a owl:InverseFunctionalProperty .",
        ":p a owl:FunctionalProperty .",
    ),
    // Reflexive, irreflexive, symmetric, asymmetric, transitive.
    (
        "owl:Thing rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:hasSelf true ] .",
        ":p a owl:ReflexiveProperty .",
        ":q a owl:ReflexiveProperty .",
    ),
    (
        ":p rdfs:domain :A ; rdfs:range :B . :A owl:disjointWith :B .",
        ":p a owl:IrreflexiveProperty .",
        ":q a owl:IrreflexiveProperty .",
    ),
    (
        ":p rdfs:domain :A ; rdfs:range :B . :A owl:disjointWith :B .",
        ":p a owl:AsymmetricProperty .",
        ":p a owl:SymmetricProperty .",
    ),
    (
        ":p owl:inverseOf :p .",
        ":p a owl:SymmetricProperty .",
        ":p a owl:AsymmetricProperty .",
    ),
    (
        ":p owl:equivalentProperty :q . :q a owl:TransitiveProperty .",
        ":p a owl:TransitiveProperty .",
        ":r a owl:TransitiveProperty .",
    ),
    // Data property axioms.
    (
        ":d rdfs:subPropertyOf :e . :e rdfs:domain :A .",
        ":d rdfs:domain :A .",
        ":d rdfs:domain :B .",
    ),
    (
        ":d rdfs:range [ a rdfs:Datatype ; owl:oneOf ( 1 2 ) ] .",
        ":d rdfs:range xsd:integer .",
        ":d rdfs:range [ a rdfs:Datatype ; owl:oneOf ( 1 ) ] .",
    ),
    (
        ":d rdfs:range [ a rdfs:Datatype ; owl:oneOf ( 1 ) ] .",
        ":d a owl:FunctionalProperty .",
        ":e a owl:FunctionalProperty .",
    ),
    (
        ":d owl:equivalentProperty :e .",
        ":e rdfs:subPropertyOf :d .",
        ":d owl:propertyDisjointWith :e .",
    ),
    (
        ":d rdfs:range xsd:string . :e rdfs:range xsd:integer .",
        ":d rdfs:subPropertyOf owl:topDataProperty .",
        ":d rdfs:subPropertyOf :e .",
    ),
    (
        ":d rdfs:domain owl:Nothing .",
        ":d rdfs:subPropertyOf :e .",
        ":e rdfs:subPropertyOf :d .",
    ),
    (
        ":d rdfs:domain :A . :e rdfs:domain :B . :A owl:disjointWith :B .",
        ":d owl:propertyDisjointWith :e .",
        ":d owl:equivalentProperty :e .",
    ),
    // Individual equality.
    (
        ":p a owl:FunctionalProperty . :a :p :b , :c . :a :q :a .",
        ":b owl:sameAs :c .",
        ":a owl:sameAs :c .",
    ),
    (
        ":a a :A . :b a [ a owl:Class ; owl:complementOf :A ] . :c a :B .",
        ":a owl:differentFrom :b .",
        "[ a owl:AllDifferent ; owl:distinctMembers ( :a :b :c ) ] .",
    ),
    // Assertions, negative ones included.
    (
        ":a a [ a owl:Class ; owl:oneOf ( :b :c ) ] . :b a :A . :c a :A .",
        ":a a :A .",
        ":a a :B .",
    ),
    (
        ":p owl:inverseOf :q . :a :p :b .",
        ":b :q :a .",
        ":a :q :b .",
    ),
    (
        ":a a [ a owl:Restriction ; owl:onProperty :p ; owl:maxCardinality 0 ] .",
        "[ a owl:NegativePropertyAssertion ; owl:sourceIndividual :a ; \
           owl:assertionProperty :p ; owl:targetIndividual :b ] .",
        "[ a owl:NegativePropertyAssertion ; owl:sourceIndividual :b ; \
           owl:assertionProperty :p ; owl:targetIndividual :a ] .",
    ),
    (
        ":a a [ a owl:Restriction ; owl:onProperty :d ; owl:hasValue 5 ] .",
        ":a :d \"5\"^^xsd:decimal .",
        ":a :d 6 .",
    ),
    (
        ":a :d 5 . :d a owl:FunctionalProperty .",
        "[ a owl:NegativePropertyAssertion ; owl:sourceIndividual :a ; \
           owl:assertionProperty :d ; owl:targetValue 6 ] .",
        "[ a owl:NegativePropertyAssertion ; owl:sourceIndividual :b ; \
           owl:assertionProperty :d ; owl:targetValue 6 ] .",
    ),
    // The top and bottom object properties (#4762).
    (
        ":a a :A .",
        ":a owl:topObjectProperty :b . :p rdfs:subPropertyOf owl:topObjectProperty .",
        "owl:topObjectProperty rdfs:subPropertyOf :p .",
    ),
    (
        ":p rdfs:domain owl:Nothing .",
        ":p rdfs:subPropertyOf owl:bottomObjectProperty .",
        ":q rdfs:subPropertyOf owl:bottomObjectProperty .",
    ),
    // Annotations and declarations carry no logical meaning.
    (
        ":a a :A .",
        ":Z a owl:Class ; rdfs:label \"z\" .",
        ":a a :Z . :Z a owl:Class .",
    ),
];

#[test]
fn every_axiom_kind_is_decided_both_ways() {
    for &(premise, yes, no) in CASES {
        assert_eq!(
            entail(premise, yes),
            Entailment::Entailed,
            "{premise} |= {yes}"
        );
        assert_eq!(
            entail(premise, no),
            Entailment::NotEntailed,
            "{premise} |= {no}"
        );
        // One failing conjunct fails the whole conclusion.
        let both = format!("{yes} {no}");
        assert_eq!(
            entail(premise, &both),
            Entailment::NotEntailed,
            "{premise} |= {both}"
        );
        // An inconsistent premise entails everything.
        let absurd = format!("{premise} :absurd a owl:Nothing .");
        assert_eq!(
            entail(&absurd, no),
            Entailment::Entailed,
            "{absurd} |= {no}"
        );
    }
}

#[test]
fn blank_nodes_of_the_conclusion_are_existential() {
    let some =
        |c| format!(":a a [ a owl:Restriction ; owl:onProperty :p ; owl:someValuesFrom {c} ] .");
    for (premise, conclusion, expected) in [
        (some(":A"), ":a :p _:x . _:x a :A .", Entailment::Entailed),
        (
            some(":A"),
            ":a :p _:x . _:x a :B .",
            Entailment::NotEntailed,
        ),
        // Without a named neighbour: some element is in the class.
        (some(":A"), "_:x a :A .", Entailment::Entailed),
        (some(":A"), "_:x a :B .", Entailment::NotEntailed),
        (some(":A"), "_:x :p _:y . _:y a :A .", Entailment::Entailed),
        // The two memberships need not be of one element.
        (
            ":a a :A . :b a :B .".into(),
            "_:x a :A . _:y a :B .",
            Entailment::Entailed,
        ),
        (
            ":a a :A . :b a :B .".into(),
            "_:x a :A , :B .",
            Entailment::NotEntailed,
        ),
        // Two named neighbours, on either side of the blank node.
        (
            ":a :p :c . :b :p :c .".into(),
            ":a :p _:x . :b :p _:x .",
            Entailment::Entailed,
        ),
        (
            ":a :p :c . :b :p :d1 .".into(),
            ":a :p _:x . :b :p _:x .",
            Entailment::NotEntailed,
        ),
        (
            ":a :p :c . :c :q :b . :c :d 1 .".into(),
            ":a :p _:x . _:x :q :b ; :d 1 .",
            Entailment::Entailed,
        ),
        (
            ":a :p :c . :c :q :b . :c :d 1 .".into(),
            ":a :p _:x . _:x :q :b ; :d 2 .",
            Entailment::NotEntailed,
        ),
        // A tree entered from below: the named node hangs off a leaf.
        (
            ":t :p :u . :t :q :v . :v :r :a . :u a :A .".into(),
            "_:t :p _:u . _:t :q _:v . _:v :r :a . _:u a :A .",
            Entailment::Entailed,
        ),
        (
            ":t :p :u . :t2 :q :v . :v :r :a . :u a :A .".into(),
            "_:t :p _:u . _:t :q _:v . _:v :r :a . _:u a :A .",
            Entailment::NotEntailed,
        ),
        // A loop on one blank node, and negative assertions about one.
        (":a :p :a .".into(), "_:x :p _:x .", Entailment::Entailed),
        (":a :p :b .".into(), "_:x :p _:x .", Entailment::NotEntailed),
        (
            ":a a [ a owl:Restriction ; owl:onProperty :p ; owl:maxCardinality 0 ] .".into(),
            "[ a owl:NegativePropertyAssertion ; owl:sourceIndividual _:x ; \
               owl:assertionProperty :p ; owl:targetIndividual :b ] .",
            Entailment::Entailed,
        ),
        (
            ":a :p :b .".into(),
            "[ a owl:NegativePropertyAssertion ; owl:sourceIndividual _:x ; \
               owl:assertionProperty :p ; owl:targetIndividual :b ] .",
            Entailment::NotEntailed,
        ),
        // A blank node with the label of one in the premise is still a variable.
        (
            "_:x a :A . :b a :B .".into(),
            "_:x a :B .",
            Entailment::Entailed,
        ),
    ] {
        assert_eq!(
            entail(&premise, conclusion),
            expected,
            "{premise} |= {conclusion}"
        );
    }
}

#[test]
fn a_long_chain_of_blank_nodes_is_rolled_up_or_refused() {
    let chain = |n: usize| -> String {
        let edge = |i| format!("_:n{i} :p _:n{} .\n", i + 1);
        (0..n).map(edge).collect()
    };
    assert_eq!(entail(":a :p :a .", &chain(60)), Entailment::Entailed);
    assert_eq!(
        entail(":a :p :a .", &format!("{} _:n60 a :A .", chain(60))),
        Entailment::NotEntailed
    );
    // Without a verdict, and without a stack overflow.
    unencoded(":a :p :a .", &chain(50_000));
}

#[test]
fn what_has_no_refutation_gets_no_verdict() {
    // A cycle, parallel edges, equality and a shared nominal between blank nodes.
    unencoded(":a :p :a .", "_:x :p _:y . _:y :p _:x .");
    unencoded(":a :p :a .", "_:x :p _:y ; :q _:y .");
    unencoded(":a :p :a .", ":a owl:sameAs _:x .");
    unencoded(
        ":a :p :a .",
        "_:x :p _:y . [ a owl:NegativePropertyAssertion ; owl:sourceIndividual _:x ; \
         owl:assertionProperty :q ; owl:targetIndividual _:y ] .",
    );
    // A key or a datatype definition is only recognised when the premise states it.
    let key = ":A owl:hasKey ( :p ) .";
    unencoded(":a a :A .", key);
    assert_eq!(entail(key, key), Entailment::Entailed);
    assert_eq!(
        entail(
            ":A owl:hasKey ( :p ) . :a a owl:Nothing .",
            ":A owl:hasKey ( :q ) ."
        ),
        Entailment::Entailed
    );
    // No literal of the premise separates these two, and none has to exist.
    unencoded(
        ":d rdfs:range xsd:integer . :e rdfs:range xsd:decimal .",
        ":d rdfs:subPropertyOf :e .",
    );
    // An ill-typed literal has no value, so the conclusion holds in no model.
    unencoded(":a :d 1 .", ":a :d \"x\"^^xsd:integer .");
    // A conjunct that fails still settles the conclusion; one that holds does not.
    let cycle = "_:x :p _:y . _:y :p _:x .";
    assert_eq!(
        entail(":a a :A .", &format!("{cycle} :a a :B .")),
        Entailment::NotEntailed
    );
    unencoded(":a a :A .", &format!("{cycle} :a a :A ."));
}

#[test]
fn keys_apply_to_named_individuals_only() {
    // Two elements with the same key value need not be equal unless both are named, so the key
    // must not merge the witnesses of a refutation.
    let premise = ":A owl:hasKey ( :p ) . owl:Thing rdfs:subClassOf :A . :b :q :b .";
    assert_eq!(
        entail(premise, ":p a owl:InverseFunctionalProperty ."),
        Entailment::NotEntailed
    );
    assert_eq!(
        entail(
            &format!("{premise} :a :p :b . :c :p :b ."),
            ":a owl:sameAs :c ."
        ),
        Entailment::Entailed
    );
    // `:new` is in no axiom of the premise: whether the key covers it depends on whether it
    // counts as named there.
    unencoded(premise, ":new a :B .");
}

#[test]
fn a_stated_key_covers_the_individuals_of_its_own_ontology() {
    let premise = ":A owl:hasKey ( :p ) . :a a :A ; :p :b .";
    let key = ":A owl:hasKey ( :p ) .";
    assert_eq!(entail(premise, key), Entailment::Entailed);
    let declared = format!("{key} :b a owl:NamedIndividual .");
    assert_eq!(entail(premise, &declared), Entailment::Entailed);
    // An element named only by the conclusion can share the key value of `:a`.
    unencoded(premise, &format!("{key} :new a owl:NamedIndividual ."));
}

#[test]
fn an_import_of_the_conclusion_is_never_entailed() {
    let import = "<http://o> a owl:Ontology ; owl:imports <http://other> .";
    unencoded(":a a :A .", &format!("{import} :a a :A ."));
    // Without the import it is already not entailed.
    assert_eq!(
        entail(":a a :A .", &format!("{import} :a a :B .")),
        Entailment::NotEntailed
    );
    // An unloaded import of the premise can add to it, not take from it.
    let premise = format!("{import} :a a :A .");
    assert_eq!(entail(&premise, ":a a :A ."), Entailment::Entailed);
    assert!(matches!(
        entail(&premise, ":a a :B ."),
        Entailment::Unknown(EntailmentUnknown::Reasoner(_))
    ));
}

#[test]
fn a_punned_class_of_the_premise_is_read_in_the_conclusion() {
    // Only the declaration taken over from the premise says that `:P` is a class too.
    let premise = ":P a owl:Class , owl:ObjectProperty ; rdfs:subClassOf :A . :x a :P .";
    assert_eq!(
        entail(premise, ":P rdfs:subClassOf :A ."),
        Entailment::Entailed
    );
}

#[test]
fn a_premise_read_only_in_part_supports_no_counter_model() {
    // `:u` is undeclared, so its triple is read as an annotation; what follows without it
    // follows with it.
    let premise = ":A rdfs:subClassOf :B . :A :u \"x\" .";
    assert_eq!(
        entail(premise, ":A rdfs:subClassOf :B ."),
        Entailment::Entailed
    );
    assert_eq!(
        entail(
            premise,
            ":A rdfs:subClassOf [ a owl:Class ; owl:unionOf ( :B :C ) ] ."
        ),
        Entailment::Entailed
    );
    assert!(matches!(
        entail(premise, ":B rdfs:subClassOf :A ."),
        Entailment::Unknown(EntailmentUnknown::Misread(_))
    ));
    // The same in the conclusion: nothing is entailed by leaving a triple out.
    assert!(matches!(
        entail(":a a :A .", ":a :u :b ."),
        Entailment::Unknown(EntailmentUnknown::Misread(_) | EntailmentUnknown::Conclusion(_))
    ));
}

#[test]
fn reserved_vocabulary_as_an_entity_gets_no_verdict() {
    // Read as if `owl:Thing` were an individual name like any other.
    let odd = "owl:Thing a :A .";
    for (premise, conclusion) in [(odd, ":a a :B ."), (odd, odd), (":a a :A .", odd)] {
        let e = entail(premise, conclusion);
        assert!(
            matches!(e, Entailment::Unknown(EntailmentUnknown::Misread(_))),
            "{premise} |= {conclusion}: {e:?}"
        );
    }
}

#[test]
fn an_exhausted_budget_is_unknown() {
    let mut dict = Dict::new();
    let premise = read(&mut dict, &format!("{DECLS} :A rdfs:subClassOf :B ."));
    let conclusion = read(&mut dict, ":B rdfs:subClassOf :A .");
    let none = Budget {
        max_steps: 0,
        max_nodes: 0,
    };
    assert!(matches!(
        entails(&mut dict, &premise, &conclusion, none),
        Entailment::Unknown(EntailmentUnknown::Reasoner(_))
    ));
}

/// The refutations of one call share the budget, so a wide axiom, with a refutation for each
/// pair of its operands, costs no more than a narrow one.
#[test]
fn the_budget_bounds_the_whole_call() {
    let names = |n: usize| (0..n).map(|i| format!(":i{i} ")).collect::<String>();
    let different =
        |list: &str| format!("[ a owl:AllDifferent ; owl:distinctMembers ( {list} ) ] .");
    let wide = names(600);
    let mut dict = Dict::new();
    let premise = read(&mut dict, &different(&wide));
    let reversed: String = wide
        .split_whitespace()
        .rev()
        .flat_map(|i| [i, " "])
        .collect();
    let conclusion = read(&mut dict, &different(&reversed));
    let budget = Budget {
        max_steps: 10_000,
        ..Budget::default()
    };
    let start = std::time::Instant::now();
    assert!(matches!(
        entails(&mut dict, &premise, &conclusion, budget),
        Entailment::Unknown(EntailmentUnknown::Reasoner(_))
    ));
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    // A narrow one is still decided with the same budget.
    let premise = read(&mut dict, &different(&names(4)));
    let conclusion = read(&mut dict, &different(":i3 :i1 :i0 :i2"));
    assert_eq!(
        entails(&mut dict, &premise, &conclusion, budget),
        Entailment::Entailed
    );
}

/// What a check reads outside the reasoner is charged too.
#[test]
fn the_budget_covers_the_preparation() {
    let each = |f: &dyn Fn(usize) -> String| (0..300).map(f).collect::<String>();
    let properties = each(&|i| format!(":d{i} a owl:DatatypeProperty . "));
    let chain = each(&|i| format!(":d{i} rdfs:subPropertyOf :d{} . ", i + 1));
    let members = each(&|i| format!(":d{i} "));
    let disjoint = format!("[ a owl:AllDisjointProperties ; owl:members ( {members} ) ] .");
    let classes = each(&|i| format!(":C{i} a owl:Class . "));
    for (premise, conclusion, want) in [
        (
            format!("{properties} :d300 a owl:DatatypeProperty . {chain}"),
            ":d0 rdfs:subPropertyOf :d300 .",
            Entailment::Entailed,
        ),
        (
            format!("{properties} {disjoint}"),
            ":d0 owl:propertyDisjointWith :d299 .",
            Entailment::Entailed,
        ),
        (
            classes,
            ":C0 rdfs:subClassOf :C1 .",
            Entailment::NotEntailed,
        ),
    ] {
        let mut dict = Dict::new();
        let premise = read(&mut dict, &premise);
        let conclusion = read(&mut dict, conclusion);
        let mut run = |max_steps| {
            let budget = Budget {
                max_steps,
                ..Budget::default()
            };
            entails(&mut dict, &premise, &conclusion, budget)
        };
        assert!(matches!(
            run(200),
            Entailment::Unknown(EntailmentUnknown::Reasoner(_))
        ));
        assert_eq!(run(1_000_000), want);
    }
}

/// A premise that settles the answer by itself is not refuted once per pair of the conclusion.
#[test]
fn a_premise_that_settles_the_answer_is_tried_once() {
    let members: String = (0..400).map(|i| format!(":i{i} ")).collect();
    let conclusion = format!("[ a owl:AllDifferent ; owl:members ( {members} ) ] .");
    let budget = Budget {
        max_steps: 20_000,
        ..Budget::default()
    };
    for (premise, settled) in [
        // Ill-typed: no model.
        (
            ":d a owl:DatatypeProperty . :a :d \"x\"^^xsd:integer .",
            true,
        ),
        // A datatype outside the map: refused.
        (":d a owl:DatatypeProperty . :a :d \"1\"^^:foo .", false),
    ] {
        let mut dict = Dict::new();
        let premise = read(&mut dict, premise);
        let conclusion = read(&mut dict, &conclusion);
        let verdict = entails(&mut dict, &premise, &conclusion, budget);
        match settled {
            true => assert_eq!(verdict, Entailment::Entailed),
            false => assert!(
                matches!(
                    &verdict,
                    Entailment::Unknown(EntailmentUnknown::Reasoner(why))
                        if *why != UnknownReason::ResourceBudget
                ),
                "{verdict:?}"
            ),
        }
    }
}

/// Every refutation is charged for the whole premise, however few axioms hold it.
#[test]
fn a_wide_premise_is_charged_for_each_refutation() {
    let list = |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<String>();
    let different = |n| {
        let members = list(n, &|i| format!(":i{i} "));
        format!("[ a owl:AllDifferent ; owl:members ( {members} ) ] .")
    };
    let values = list(300, &|i| format!("{i} "));
    let range = format!(
        ":d a owl:DatatypeProperty ; rdfs:range [ a rdfs:Datatype ; owl:oneOf ( {values} ) ] ."
    );
    let ask = |premise: &str, max_steps| {
        let mut dict = Dict::new();
        let premise = read(&mut dict, premise);
        let conclusion = read(
            &mut dict,
            ":i0 owl:differentFrom :i1 . :i1 owl:differentFrom :i2 . :i2 owl:differentFrom :i3 .",
        );
        let budget = Budget {
            max_steps,
            ..Budget::default()
        };
        entails(&mut dict, &premise, &conclusion, budget)
    };
    for premise in [different(300), format!("{range} {}", different(4))] {
        assert!(matches!(
            ask(&premise, 700),
            Entailment::Unknown(EntailmentUnknown::Reasoner(_))
        ));
        assert_eq!(ask(&premise, 1_000_000), Entailment::Entailed);
    }
}

/// The refutations of a call share its budget: ten cost more than one, and one cannot exceed it.
#[test]
fn the_steps_of_the_reasoner_are_charged() {
    let each = |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<String>();
    // Every `:A0` starts a chain in which each element has two successors.
    let some = |p: &str, i: usize| {
        format!("[ a owl:Restriction ; owl:onProperty {p} ; owl:someValuesFrom :A{i} ]")
    };
    let premise = [
        ":p a owl:ObjectProperty ; rdfs:domain :D . :q a owl:ObjectProperty . ".to_string(),
        each(12, &|i| {
            let (p, q) = (some(":p", i + 1), some(":q", i + 1));
            format!(":A{i} rdfs:subClassOf {p} , {q} . ")
        }),
        each(10, &|i| format!(":x{i} a :A0 . ")),
    ]
    .concat();
    let ask = |conclusion: &str, max_steps| {
        let mut dict = Dict::new();
        let premise = read(&mut dict, &premise);
        let conclusion = read(&mut dict, conclusion);
        let budget = Budget {
            max_steps,
            ..Budget::default()
        };
        entails(&mut dict, &premise, &conclusion, budget)
    };
    let all = each(10, &|i| format!(":x{i} a :D . "));
    for (conclusion, few, many, want) in [
        (&all[..], 4_000, 100_000, Entailment::Entailed),
        (":x0 a :E .", 1_000, 100_000, Entailment::NotEntailed),
    ] {
        assert!(matches!(
            ask(conclusion, few),
            Entailment::Unknown(EntailmentUnknown::Reasoner(_))
        ));
        assert_eq!(ask(conclusion, many), want);
    }
    // Two refutations fit where a model of the premise does not.
    let two = ":x0 a :D . :x1 a :D .";
    assert_eq!(ask(two, 2_000), Entailment::Entailed);
}

/// An inconsistent premise entails what no refutation expresses, with the whole budget to
/// find that out.
#[test]
fn an_inconsistent_premise_gets_the_rest_of_the_budget() {
    let some = |p: &str, i: usize| {
        format!("[ a owl:Restriction ; owl:onProperty {p} ; owl:someValuesFrom :A{i} ]")
    };
    let chain: String = (0..12)
        .map(|i| {
            let (p, q) = (some(":p", i + 1), some(":q", i + 1));
            format!(":A{i} rdfs:subClassOf {p} , {q} . ")
        })
        .collect();
    let either: String = (0..10)
        .map(|i| format!(":x{i} a [ a owl:Class ; owl:unionOf ( :A0 :B{i} ) ] . "))
        .collect();
    let premise = format!(
        ":p a owl:ObjectProperty . :q a owl:ObjectProperty . {chain} {either} \
         :A12 rdfs:subClassOf owl:Nothing . :x0 a :A0 ."
    );
    let mut dict = Dict::new();
    let premise = read(&mut dict, &premise);
    let conclusion = read(&mut dict, ":A0 owl:hasKey ( :p ) .");
    let budget = Budget {
        max_steps: 10_000,
        ..Budget::default()
    };
    assert_eq!(
        entails(&mut dict, &premise, &conclusion, budget),
        Entailment::Entailed
    );
}

/// So is the closure of the role hierarchy, which can outgrow the premise.
#[test]
fn a_deep_role_hierarchy_is_charged() {
    let chain: String = (0..200)
        .map(|i| {
            let above = i + 1;
            format!(":r{i} a owl:ObjectProperty ; rdfs:subPropertyOf :r{above} . ")
        })
        .collect();
    let premise = format!("{chain} :r200 a owl:ObjectProperty . :a :r0 :b .");
    let mut dict = Dict::new();
    let premise = read(&mut dict, &premise);
    let above: String = (150..200).map(|i| format!(":a :r{i} :b . ")).collect();
    let conclusion = read(&mut dict, &above);
    let mut ask = |max_steps| {
        let budget = Budget {
            max_steps,
            ..Budget::default()
        };
        entails(&mut dict, &premise, &conclusion, budget)
    };
    assert!(matches!(
        ask(100_000),
        Entailment::Unknown(EntailmentUnknown::Reasoner(_))
    ));
    assert_eq!(ask(1_000_000), Entailment::Entailed);
}

/// The automata of non-simple roles are, each of which reads every role axiom.
#[test]
fn the_automata_of_many_roles_are_charged() {
    let premise: String = (0..300)
        .map(|i| {
            format!(
                ":t{i} a owl:ObjectProperty , owl:TransitiveProperty . :a :t{i} :b . :b :t{i} :c . "
            )
        })
        .collect();
    let mut dict = Dict::new();
    let premise = read(&mut dict, &premise);
    let far: String = (0..50).map(|i| format!(":a :t{i} :c . ")).collect();
    let conclusion = read(&mut dict, &far);
    let mut ask = |max_steps| {
        let budget = Budget {
            max_steps,
            ..Budget::default()
        };
        entails(&mut dict, &premise, &conclusion, budget)
    };
    assert!(matches!(
        ask(400_000),
        Entailment::Unknown(EntailmentUnknown::Reasoner(_))
    ));
    assert_eq!(ask(10_000_000), Entailment::Entailed);
}

/// What was prepared for a refutation counts even if the reasoner then refuses it.
#[test]
fn a_refused_refutation_is_charged() {
    let chain: String = (0..200)
        .map(|i| {
            let above = i + 1;
            format!(":r{i} a owl:ObjectProperty ; rdfs:subPropertyOf :r{above} . ")
        })
        .collect();
    let premise = format!(
        "{chain} :r200 a owl:ObjectProperty . :d a owl:DatatypeProperty . :a :r0 :b . \
         :A a owl:Class ."
    );
    let mut dict = Dict::new();
    let premise = read(&mut dict, &premise);
    let unknown: String = (0..50)
        .map(|i| {
            format!(
                ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :d ; \
                 owl:hasValue \"{i}\"^^:unknown ] . "
            )
        })
        .collect();
    let conclusion = read(&mut dict, &format!("{unknown} :b :r0 :a ."));
    let mut ask = |max_steps| {
        let budget = Budget {
            max_steps,
            ..Budget::default()
        };
        entails(&mut dict, &premise, &conclusion, budget)
    };
    assert!(matches!(
        ask(50_000),
        Entailment::Unknown(EntailmentUnknown::Reasoner(_))
    ));
    assert_eq!(ask(1_000_000), Entailment::NotEntailed);
}

/// Two properties below the same operand of a disjointness axiom are not disjoint by it.
#[test]
fn siblings_below_one_operand_are_not_disjoint() {
    let premise = ":d a owl:DatatypeProperty . :e a owl:DatatypeProperty . \
        :f a owl:DatatypeProperty . :g a owl:DatatypeProperty . :d rdfs:subPropertyOf :f . \
        :e rdfs:subPropertyOf :f . :f owl:propertyDisjointWith :g .";
    let mut dict = Dict::new();
    let premise = read(&mut dict, premise);
    for (conclusion, want) in [
        (":d owl:propertyDisjointWith :e .", Entailment::NotEntailed),
        (":d owl:propertyDisjointWith :g .", Entailment::Entailed),
    ] {
        let conclusion = read(&mut dict, conclusion);
        let verdict = entails(&mut dict, &premise, &conclusion, Budget::default());
        assert_eq!(verdict, want);
    }
}

// ------------------------------------------------------------------------------------------
// Comparison with a model enumerator
// ------------------------------------------------------------------------------------------

/// An interpretation over `{0, 1}`: classes as sets of elements, properties as sets of pairs.
struct Interpretation<'a> {
    classes: &'a BTreeMap<Id, u8>,
    roles: &'a BTreeMap<Id, u8>,
    individuals: &'a BTreeMap<Id, u8>,
}

const N: u8 = 2;

impl Interpretation<'_> {
    fn has(&self, p: &ObjectProperty, x: u8, y: u8) -> bool {
        let (x, y) = if p.is_inverse() { (y, x) } else { (x, y) };
        self.roles[&p.named()] >> (x * N + y) & 1 == 1
    }

    fn at(&self, i: &Individual) -> u8 {
        self.individuals[&i.id()]
    }

    fn is(&self, x: u8, c: &C) -> bool {
        let count = |p: &ObjectProperty, c: &C| {
            (0..N)
                .filter(|&y| self.has(p, x, y) && self.is(y, c))
                .count() as u32
        };
        match c {
            C::Class(id) => self.classes[id] >> x & 1 == 1,
            C::Thing => true,
            C::Nothing => false,
            C::IntersectionOf(cs) => cs.iter().all(|c| self.is(x, c)),
            C::UnionOf(cs) => cs.iter().any(|c| self.is(x, c)),
            C::ComplementOf(c) => !self.is(x, c),
            C::OneOf(is) => is.iter().any(|i| self.at(i) == x),
            C::SomeValuesFrom(p, c) => count(p, c) > 0,
            C::AllValuesFrom(p, c) => (0..N).all(|y| !self.has(p, x, y) || self.is(y, c)),
            C::HasValue(p, i) => self.has(p, x, self.at(i)),
            C::HasSelf(p) => self.has(p, x, x),
            C::MinCardinality(n, p, c) => count(p, c) >= *n,
            C::MaxCardinality(n, p, c) => count(p, c) <= *n,
            C::ExactCardinality(n, p, c) => count(p, c) == *n,
            other => panic!("not generated: {other:?}"),
        }
    }

    fn holds(&self, ax: &Axiom) -> bool {
        use Axiom as A;
        let all = |f: &dyn Fn(u8) -> bool| (0..N).all(f);
        let sub = |p: &ObjectProperty, q: &ObjectProperty| {
            (0..N).all(|x| (0..N).all(|y| !self.has(p, x, y) || self.has(q, x, y)))
        };
        match ax {
            A::SubClassOf(c, d) => all(&|x| !self.is(x, c) || self.is(x, d)),
            A::EquivalentClasses(cs) => {
                all(&|x| cs.iter().all(|c| self.is(x, c) == self.is(x, &cs[0])))
            }
            A::DisjointClasses(cs) => all(&|x| cs.iter().filter(|c| self.is(x, c)).count() <= 1),
            A::DisjointUnion(c, cs) => all(&|x| {
                cs.iter().filter(|c| self.is(x, c)).count()
                    == usize::from(self.is(x, &C::Class(*c)))
            }),
            A::SubObjectPropertyOf(chain, sup) => all(&|x| {
                let mut ends = 1u8 << x;
                for p in chain {
                    ends = (0..N)
                        .filter(|&z| (0..N).any(|y| ends >> y & 1 == 1 && self.has(p, y, z)))
                        .fold(0, |s, z| s | 1 << z);
                }
                (0..N).all(|z| ends >> z & 1 == 0 || self.has(sup, x, z))
            }),
            A::EquivalentObjectProperties(ps) => {
                ps.iter().all(|p| sub(p, &ps[0]) && sub(&ps[0], p))
            }
            A::DisjointObjectProperties(ps) => {
                all(&|x| (0..N).all(|y| ps.iter().filter(|p| self.has(p, x, y)).count() <= 1))
            }
            A::InverseObjectProperties(p, q) => sub(p, &q.inverse()) && sub(&q.inverse(), p),
            A::ObjectPropertyDomain(p, c) => {
                all(&|x| self.is(x, c) || (0..N).all(|y| !self.has(p, x, y)))
            }
            A::ObjectPropertyRange(p, c) => {
                all(&|y| self.is(y, c) || (0..N).all(|x| !self.has(p, x, y)))
            }
            A::FunctionalObjectProperty(p) => {
                all(&|x| (0..N).filter(|&y| self.has(p, x, y)).count() <= 1)
            }
            A::InverseFunctionalObjectProperty(p) => {
                all(&|y| (0..N).filter(|&x| self.has(p, x, y)).count() <= 1)
            }
            A::ReflexiveObjectProperty(p) => all(&|x| self.has(p, x, x)),
            A::IrreflexiveObjectProperty(p) => all(&|x| !self.has(p, x, x)),
            A::SymmetricObjectProperty(p) => sub(p, &p.inverse()),
            A::AsymmetricObjectProperty(p) => {
                all(&|x| (0..N).all(|y| !(self.has(p, x, y) && self.has(p, y, x))))
            }
            A::TransitiveObjectProperty(p) => self.holds(&A::SubObjectPropertyOf(vec![*p, *p], *p)),
            A::SameIndividual(is) => is.iter().all(|i| self.at(i) == self.at(&is[0])),
            A::DifferentIndividuals(is) => {
                (0..is.len()).all(|i| is[i + 1..].iter().all(|j| self.at(j) != self.at(&is[i])))
            }
            A::ClassAssertion(c, i) => self.is(self.at(i), c),
            A::ObjectPropertyAssertion(p, a, b) => self.has(p, self.at(a), self.at(b)),
            A::NegativeObjectPropertyAssertion(p, a, b) => !self.has(p, self.at(a), self.at(b)),
            other => panic!("not generated: {other:?}"),
        }
    }
}

/// Every map from `keys` to `0..values`.
fn maps(keys: &[Id], values: u8) -> Vec<BTreeMap<Id, u8>> {
    let mut out = vec![BTreeMap::new()];
    for &k in keys {
        out = out
            .iter()
            .flat_map(|m| {
                (0..values).map(move |v| {
                    let mut m = m.clone();
                    m.insert(k, v);
                    m
                })
            })
            .collect();
    }
    out
}

/// Whether every interpretation over two elements that satisfies `premise` satisfies
/// `conclusion`, whose blank nodes are existential.
fn holds_in_small_models(dict: &Dict, premise: &Ontology, conclusion: &Ontology) -> bool {
    let id = |s: &str| {
        let iri = oxrdf::NamedNode::new_unchecked(format!("http://ex/{s}"));
        dict.lookup(&oxrdf::Term::NamedNode(iri))
    };
    let mut blanks: Vec<Id> = Vec::new();
    for rec in conclusion.logical_axioms() {
        let is = match &rec.axiom {
            Axiom::ClassAssertion(_, a) => vec![a],
            Axiom::ObjectPropertyAssertion(_, a, b) => vec![a, b],
            _ => continue,
        };
        blanks.extend(is.iter().filter_map(|i| match i {
            Individual::Anonymous(x) => Some(*x),
            Individual::Named(_) => None,
        }));
    }
    blanks.sort_unstable();
    blanks.dedup();
    let individuals = maps(&[id("a"), id("b")], N);
    let choices = maps(&blanks, N);
    for classes in &maps(&[id("A"), id("B")], 1 << N) {
        for roles in &maps(&[id("p"), id("q")], 1 << (N * N)) {
            for individuals in &individuals {
                let all = |onto: &Ontology, individuals: &BTreeMap<Id, u8>| {
                    let i = Interpretation {
                        classes,
                        roles,
                        individuals,
                    };
                    onto.logical_axioms().all(|r| i.holds(&r.axiom))
                };
                let satisfied = |blank: &BTreeMap<Id, u8>| {
                    let mut names = individuals.clone();
                    names.extend(blank);
                    all(conclusion, &names)
                };
                if all(premise, individuals) && !choices.iter().any(satisfied) {
                    return false;
                }
            }
        }
    }
    true
}

/// Axioms over the classes `:A :B`, the properties `:p :q` and the individuals `:a :b`.
const POOL: &[&str] = &[
    ":A rdfs:subClassOf :B .",
    ":B rdfs:subClassOf [ a owl:Class ; owl:complementOf :A ] .",
    ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:someValuesFrom :B ] .",
    ":B rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:allValuesFrom :A ] .",
    "[ a owl:Restriction ; owl:onProperty :q ; owl:hasValue :a ] rdfs:subClassOf :A .",
    "owl:Thing rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :q ; owl:cardinality 1 ] .",
    ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty [ owl:inverseOf :p ] ; owl:minCardinality 2 ] .",
    ":B rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:hasSelf true ] .",
    "owl:Thing rdfs:subClassOf [ a owl:Class ; owl:unionOf ( :A :B ) ] .",
    ":A owl:equivalentClass [ a owl:Class ; owl:oneOf ( :a ) ] .",
    ":A owl:equivalentClass :B .",
    ":A owl:disjointWith :B .",
    ":p rdfs:subPropertyOf :q .",
    ":q rdfs:subPropertyOf [ owl:inverseOf :p ] .",
    ":p owl:equivalentProperty :q .",
    ":p owl:propertyDisjointWith :q .",
    ":p owl:inverseOf :q .",
    ":q owl:propertyChainAxiom ( :p :p ) .",
    ":p rdfs:domain :A .",
    ":q rdfs:range :B .",
    ":p a owl:FunctionalProperty .",
    ":q a owl:InverseFunctionalProperty .",
    ":p a owl:ReflexiveProperty .",
    ":q a owl:IrreflexiveProperty .",
    ":p a owl:SymmetricProperty .",
    ":q a owl:AsymmetricProperty .",
    ":p a owl:TransitiveProperty .",
    ":a owl:sameAs :b .",
    ":a owl:differentFrom :b .",
    ":a a :A .",
    ":b a [ a owl:Class ; owl:complementOf :B ] .",
    ":a :p :b .",
    ":b :q :a .",
    "[ a owl:NegativePropertyAssertion ; owl:sourceIndividual :a ; \
       owl:assertionProperty :p ; owl:targetIndividual :a ] .",
];

/// Conclusions with blank nodes.
const EXISTENTIAL: &[&str] = &[
    "_:x a :A .",
    "_:x a :A , :B .",
    ":a :p _:x .",
    "_:x :q :a . _:x a :B .",
    ":a :p _:x . _:x :q :b .",
    "_:x :p _:y . _:y :q _:z .",
    "_:x :p _:x .",
];

#[test]
fn verdicts_match_the_models_over_two_elements() {
    let entities = ":A a owl:Class . :B a owl:Class . :p a owl:ObjectProperty . \
                    :q a owl:ObjectProperty . :a a owl:NamedIndividual . \
                    :b a owl:NamedIndividual .";
    // With this every model has exactly two elements, so the enumeration is exact both ways.
    let closed = ":a owl:differentFrom :b . \
                  owl:Thing rdfs:subClassOf [ a owl:Class ; owl:oneOf ( :a :b ) ] .";
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut pick = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let (mut yes, mut no) = (0, 0);
    for round in 0..600 {
        let mut premise = String::from(entities);
        let exact = round % 4 != 0;
        if exact {
            premise += closed;
        }
        for _ in 0..1 + pick(3) {
            premise += POOL[pick(POOL.len())];
        }
        let conclusion = match pick(4) {
            0 => EXISTENTIAL[pick(EXISTENTIAL.len())],
            _ => POOL[pick(POOL.len())],
        };
        let mut dict = Dict::new();
        let p = read(&mut dict, &premise);
        let c = read(&mut dict, conclusion);
        let verdict = entails(&mut dict, &p, &c, Budget::default());
        let onto = extract(&dict, &p).expect("premise");
        // The conclusion alone, its entities declared.
        let mut c = c;
        c.extend(read(&mut dict, entities));
        let concl = extract(&dict, &c).expect("conclusion");
        let small = holds_in_small_models(&dict, &onto, &concl);
        match verdict {
            Entailment::Entailed => {
                yes += 1;
                assert!(small, "wrongly entailed: {premise} |= {conclusion}");
            }
            Entailment::NotEntailed => {
                no += 1;
                assert!(
                    !(exact && small),
                    "wrongly not entailed: {premise} |= {conclusion}"
                );
            }
            Entailment::Unknown(why) => match why {
                // A non-simple property where OWL 2 DL wants a simple one.
                EntailmentUnknown::Reasoner(_) => {}
                other => panic!("{premise} |= {conclusion}: {other:?}"),
            },
        }
    }
    // Neither verdict is rare, so both directions were really compared.
    assert!(yes > 50 && no > 50, "{yes} entailed, {no} not entailed");
}

/// What the premise says of a term is known when the conclusion uses it without a declaration.
#[test]
fn the_conclusion_takes_its_declarations_from_the_premise() {
    for (premise, conclusion) in [
        // A kind that the premise only implies.
        (
            ":u a owl:TransitiveProperty . :a :u :b . :b :u :c .",
            ":a :u :c .",
        ),
        // A kind that only its use in the premise shows.
        (
            ":u rdfs:range :A . :A a owl:Class . :a :u :b .",
            ":a :u :b .",
        ),
        // An annotation property says nothing, so it is no reason to refuse the rest.
        (
            ":note a owl:AnnotationProperty . :a a :A .",
            ":a a :A ; :note \"x\" .",
        ),
        // Properties of the vocabulary are not declared a second time.
        (
            ":a owl:topObjectProperty :b .",
            ":b owl:topObjectProperty :a .",
        ),
        (
            ":p rdfs:subPropertyOf owl:bottomObjectProperty .",
            ":p rdfs:subPropertyOf owl:bottomObjectProperty .",
        ),
        // Nor its datatypes, but those of the ontology are.
        (
            ":T a rdfs:Datatype ; owl:equivalentClass [ a rdfs:Datatype ; owl:oneOf ( 1 2 ) ] .
             :d rdfs:range :T .",
            ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :d ; owl:allValuesFrom :T ] .",
        ),
        (
            ":d rdfs:range xsd:byte .",
            ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :d ;
                                  owl:allValuesFrom xsd:integer ] .",
        ),
    ] {
        let found = entail(premise, conclusion);
        assert_eq!(found, Entailment::Entailed, "{premise} |= {conclusion}");
    }
}

/// Negative assertions about somebody the conclusion doesn't name.
#[test]
fn negative_assertions_about_blank_nodes_are_existential() {
    let not = |from: &str, p: &str, to: &str| {
        let target = if p == ":d" {
            "targetValue"
        } else {
            "targetIndividual"
        };
        format!(
            "[ a owl:NegativePropertyAssertion ; owl:sourceIndividual {from} ;
               owl:assertionProperty {p} ; owl:{target} {to} ] ."
        )
    };
    let none =
        |p: &str| format!("[ a owl:Restriction ; owl:onProperty {p} ; owl:maxCardinality 0 ]");
    let only =
        |i: &str| format!("owl:Thing owl:equivalentClass [ a owl:Class ; owl:oneOf ( {i} ) ] .");
    let inverse = "[ owl:inverseOf :p ]";
    let towards_a = "owl:Thing rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:hasValue :a ] .
        :a a [ a owl:Restriction ; owl:onProperty :p ; owl:maxCardinality 1 ] ; owl:differentFrom :b .";
    for (premise, conclusion, entailed) in [
        // Nothing has a :p from or to :a, so there is an element without one.
        (
            format!(":a a {} .", none(":p")),
            not(":a", ":p", "_:x"),
            true,
        ),
        (
            format!(":a a {} .", none(inverse)),
            not("_:x", ":p", ":a"),
            true,
        ),
        (
            format!(":a a {} .", none(":d")),
            not("_:x", ":d", "1"),
            true,
        ),
        (":a :d 1 .".into(), not("_:x", ":d", "1"), false),
        (":a a :A .".into(), not(":a", ":p", "_:x"), false),
        // The only element is related to itself.
        (
            format!("{} :a :p :a .", only(":a")),
            not(":a", ":p", "_:x"),
            false,
        ),
        (
            format!("{} :a :p :a .", only(":a")),
            not("_:x", ":p", ":a"),
            false,
        ),
        // Everybody has :a at the other end, and :a has nobody else.
        (towards_a.into(), not(":a", ":p", "_:x"), true),
        (towards_a.into(), not("_:x", ":p", ":a"), false),
    ] {
        let want = if entailed {
            Entailment::Entailed
        } else {
            Entailment::NotEntailed
        };
        assert_eq!(
            entail(&premise, &conclusion),
            want,
            "{premise} |= {conclusion}"
        );
    }
    // Between two blank nodes there is no such class.
    unencoded(":a a :A .", &not("_:x", ":p", "_:y"));
}

/// A blank node is no individual to name in a class, so nothing is said about such classes.
#[test]
fn blank_nodes_in_classes_of_the_conclusion_get_no_verdict() {
    for class in [
        "[ a owl:Class ; owl:oneOf ( _:x ) ]",
        "[ a owl:Class ; owl:oneOf ( :a _:x ) ]",
        "[ a owl:Restriction ; owl:onProperty :p ; owl:hasValue _:x ]",
        "[ a owl:Class ; owl:unionOf ( [ a owl:Class ; owl:oneOf ( _:x ) ] :A ) ]",
        "[ a owl:Class ; owl:unionOf ( [ a owl:Class ; owl:oneOf ( _:x ) ] [ a owl:Class ; owl:oneOf ( :b ) ] ) ]",
        "[ a owl:Class ; owl:unionOf ( [ a owl:Class ; owl:oneOf ( _:x ) ] [ a owl:Class ; owl:oneOf ( _:y ) ] ) ]",
    ] {
        unencoded(":a :p :b .", &format!(":a a {class} . _:x a owl:Thing . _:y a owl:Thing ."));
    }
    // Two literals without a value are no better than one.
    let has = |l: &str| {
        format!("[ a owl:Restriction ; owl:onProperty :d ; owl:hasValue \"{l}\"^^xsd:integer ]")
    };
    unencoded(
        ":a :d 1 .",
        &format!("{} rdfs:subClassOf {} .", has("one"), has("two")),
    );
}
