//! Domains, ranges, reflexive properties, property chains and disjoint class lists, and the count
//! of the property axioms that are left out. Each expected subsumption follows from the axioms in
//! the comment next to it; `against_owl_dl.rs` compares random ontologies with a second reasoner.

use oxrdf::{NamedNode, Term};
use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use sparq_reason_el::{ClassHierarchy, Classifier};

const PRE: &str = r#"
    @prefix : <http://ex/> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
"#;

struct Classified {
    dict: Dict,
    hierarchy: ClassHierarchy,
}

impl Classified {
    fn id(&self, name: &str) -> Id {
        id(&self.dict, name)
    }

    fn below(&self, sub: &str, sup: &str) -> bool {
        self.hierarchy.is_subclass_of(self.id(sub), self.id(sup))
    }

    fn unsatisfiable(&self, class: &str) -> bool {
        let unsatisfiable = self.hierarchy.unsatisfiable_classes();
        unsatisfiable.contains(&self.id(class))
    }

    fn skipped(&self) -> usize {
        self.hierarchy.report().skipped_axioms
    }
}

fn id(dict: &Dict, name: &str) -> Id {
    let iri = format!("http://ex/{name}");
    dict.lookup(&Term::NamedNode(NamedNode::new_unchecked(iri)))
}

fn parse(ttl: &str) -> (Dict, Vec<[Id; 3]>) {
    Graph::parse_to_triples(&format!("{PRE}{ttl}"), "turtle").expect("parse")
}

fn classify(ttl: &str) -> Classified {
    let (dict, triples) = parse(ttl);
    let hierarchy = Classifier::classify(&dict, &triples);
    Classified { dict, hierarchy }
}

const A_HAS_R_B: &str = ":A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] .";

#[test]
fn a_domain_holds_for_every_class_with_that_property() {
    let c = classify(&format!(
        "{A_HAS_R_B}
         :r rdfs:domain [ owl:intersectionOf ( :D [ owl:onProperty :s ; owl:someValuesFrom :E ] ) ] .
         [ owl:onProperty :s ; owl:someValuesFrom :E ] rdfs:subClassOf :F .
         :X rdfs:subClassOf :B ."
    ));
    assert!(c.below("A", "D") && c.below("A", "F"));
    assert!(!c.below("B", "D") && !c.below("X", "D"));
    assert_eq!(c.skipped(), 0);
}

#[test]
fn a_range_holds_for_every_value_and_only_there() {
    // A ⊑ ∃r.B and ⊤ ⊑ ∀r.D give A ⊑ ∃r.(B ⊓ D).
    let c = classify(&format!(
        "{A_HAS_R_B} :r rdfs:range :D .
         [ owl:onProperty :r ; owl:someValuesFrom [ owl:intersectionOf ( :B :D ) ] ]
           rdfs:subClassOf :E .
         :X rdfs:subClassOf [ owl:onProperty :s ; owl:someValuesFrom :B ] .
         [ owl:onProperty :s ; owl:someValuesFrom :D ] rdfs:subClassOf :F ."
    ));
    assert!(c.below("A", "E"));
    assert!(!c.below("B", "D"), "not every B is the value of an r");
    assert!(!c.below("X", "F"), "s has no range");
    assert_eq!(c.skipped(), 0);
}

#[test]
fn a_range_that_mentions_its_own_property_ends() {
    // Every r-value has an r-value itself: r ranges over ∃r.D, so A ⊑ ∃r.∃r.∃r.D.
    let c = classify(&format!(
        "{A_HAS_R_B} :r rdfs:range [ owl:onProperty :r ; owl:someValuesFrom :D ] .
         [ owl:onProperty :r ; owl:someValuesFrom [ owl:onProperty :r ; owl:someValuesFrom
           [ owl:onProperty :r ; owl:someValuesFrom :D ] ] ] rdfs:subClassOf :E ."
    ));
    assert!(c.below("A", "E"));
}

#[test]
fn a_range_can_clash_with_the_value() {
    let c = classify(&format!(
        "{A_HAS_R_B} :r rdfs:range :D . :D owl:disjointWith :B ."
    ));
    assert!(c.unsatisfiable("A"));
    assert!(!c.unsatisfiable("B"));
}

#[test]
fn a_range_holds_for_a_named_value() {
    // i is a D as soon as some B exists, and then so is the s-value of every X.
    let ttl = ":r rdfs:range :D .
         :B rdfs:subClassOf [ owl:onProperty :r ; owl:hasValue :i ] .
         [ owl:onProperty :r ; owl:someValuesFrom :D ] rdfs:subClassOf :E .
         [ owl:onProperty :s ; owl:someValuesFrom :D ] rdfs:subClassOf :E .
         :X rdfs:subClassOf [ owl:onProperty :s ; owl:hasValue :i ] .";
    let c = classify(ttl);
    assert!(c.below("B", "E"));
    assert!(!c.below("X", "E"), "with no B, nothing makes i a D");
    let c = classify(&format!("{ttl} [ owl:oneOf ( :j ) ] rdfs:subClassOf :B ."));
    assert!(c.below("B", "E") && c.below("X", "E"));
}

#[test]
fn a_reflexive_property_relates_everything_to_itself() {
    let c = classify(
        ":r a owl:ReflexiveProperty ; rdfs:range :D .
         [ owl:onProperty :r ; owl:someValuesFrom :A ] rdfs:subClassOf :E . :B rdfs:subClassOf :C .",
    );
    assert!(c.below("A", "E"));
    assert!(!c.below("B", "E"));
    assert!(
        c.below("B", "D"),
        "the range of a reflexive property is everything"
    );
}

#[test]
fn the_range_holds_for_what_is_related_to_itself() {
    let c = classify(
        ":r rdfs:range :D ; rdfs:domain :E .
         :A rdfs:subClassOf [ owl:onProperty :r ; owl:hasSelf true ] .",
    );
    assert!(c.below("A", "D") && c.below("A", "E"));
}

#[test]
fn an_individual_can_be_its_own_value_in_the_range() {
    let c = classify(
        ":J owl:equivalentClass [ a owl:Class ; owl:oneOf ( :j ) ] ;
            rdfs:subClassOf [ owl:onProperty :r ; owl:hasValue :j ] .
         [ owl:onProperty :r ; owl:hasSelf true ] rdfs:subClassOf :Own .
         :r rdfs:range :D .",
    );
    assert!(c.below("J", "Own") && c.below("J", "D"));
}

#[test]
fn all_disjoint_classes_are_pairwise_disjoint() {
    for n in 2..9 {
        let mut ttl = String::from("[ a owl:AllDisjointClasses ; owl:members (");
        (0..n).for_each(|i| ttl += &format!(" :C{i}"));
        ttl += " ) ] . :Sub rdfs:subClassOf :C0 .";
        for (i, j) in (0..n).flat_map(|i| (i + 1..n).map(move |j| (i, j))) {
            ttl += &format!(" :P{i}x{j} rdfs:subClassOf :C{i} , :C{j} .");
        }
        let c = classify(&ttl);
        for (i, j) in (0..n).flat_map(|i| (i + 1..n).map(move |j| (i, j))) {
            assert!(c.unsatisfiable(&format!("P{i}x{j}")), "{i} and {j} of {n}");
        }
        assert!((0..n).all(|i| !c.unsatisfiable(&format!("C{i}"))));
        assert!(!c.unsatisfiable("Sub"));
        assert_eq!(c.skipped(), 0);
    }
}

#[test]
fn a_disjoint_class_list_that_cannot_be_read_is_counted() {
    for members in [
        "",
        "; owl:members ( :A [ owl:unionOf ( :B :C ) ] )",
        "; owl:members ( :A :B ) , ( :B :C )",
        "; owl:members [ <http://www.w3.org/1999/02/22-rdf-syntax-ns#first> :A ]",
    ] {
        let c = classify(&format!(
            "[ a owl:AllDisjointClasses {members} ] . :X rdfs:subClassOf :A , :B ."
        ));
        assert_eq!(c.skipped(), 1, "{members}");
        assert!(!c.unsatisfiable("X"), "{members}");
    }
}

/// Property axioms the classifier does not apply, each about `:r`.
const NOT_APPLIED: &[&str] = &[
    ":r a owl:FunctionalProperty .",
    ":r a owl:InverseFunctionalProperty .",
    ":r a owl:SymmetricProperty .",
    ":r a owl:AsymmetricProperty .",
    ":r a owl:IrreflexiveProperty .",
    ":r owl:inverseOf :s .",
    ":s owl:inverseOf :r .",
    ":r owl:propertyDisjointWith :s .",
    "[ a owl:AllDisjointProperties ; owl:members ( :s :t :r ) ] .",
    ":r rdfs:domain [ owl:unionOf ( :C :D ) ] .",
    ":r rdfs:range [ owl:unionOf ( :C :D ) ] .",
    ":r rdfs:range xsd:string .",
    ":r rdfs:range owl:real .",
    ":r rdfs:range <http://www.w3.org/1999/02/22-rdf-syntax-ns#langString> .",
    ":r a owl:DatatypeProperty ; rdfs:range :myType .",
    ":r rdfs:range :myType . :myType a rdfs:Datatype .",
];

#[test]
fn a_property_axiom_that_is_left_out_counts_if_a_class_uses_the_property() {
    for axiom in NOT_APPLIED {
        assert_eq!(
            classify(&format!("{A_HAS_R_B} {axiom}")).skipped(),
            1,
            "{axiom}"
        );
        // A model can leave a property empty that no class expression mentions.
        assert_eq!(
            classify(&format!(":A rdfs:subClassOf :B . {axiom}")).skipped(),
            0,
            "{axiom}"
        );
    }
    assert_eq!(
        classify(&format!("{A_HAS_R_B} :r rdfs:range rdfs:Literal .")).skipped(),
        0
    );
    let reflexive = ":r a owl:ReflexiveProperty , owl:FunctionalProperty .";
    assert_eq!(
        classify(reflexive).skipped(),
        1,
        "a reflexive property is never empty"
    );
    let union = ":D owl:disjointUnionOf ( :A :B ) .";
    assert_eq!(classify(union).skipped(), 1);
    assert_eq!(
        classify("[ a owl:AllDisjointProperties ] .").skipped(),
        1,
        "no members"
    );
}

#[test]
fn the_domain_and_range_of_an_annotation_property_say_nothing() {
    let c = classify(&format!(
        "{A_HAS_R_B} :r a owl:AnnotationProperty ; rdfs:domain :D ; rdfs:range xsd:string , :E .
         [ owl:onProperty :r ; owl:someValuesFrom :E ] rdfs:subClassOf :F ."
    ));
    assert!(!c.below("A", "D") && !c.below("A", "F"));
    assert_eq!(c.skipped(), 0);
}

const HIERARCHY: &[&str] = &[
    ":r rdfs:subPropertyOf :s .",
    ":r owl:equivalentProperty :s .",
    ":s owl:equivalentProperty :r .",
    ":s owl:propertyChainAxiom ( :r ) .",
];

#[cfg(not(feature = "rbox"))]
#[test]
fn without_rbox_the_property_hierarchy_is_counted() {
    let more = [
        ":r a owl:TransitiveProperty .",
        ":s owl:propertyChainAxiom ( :r :r ) .",
        ":s rdfs:subPropertyOf :t . :r rdfs:subPropertyOf :s .",
    ];
    for axiom in HIERARCHY.iter().chain(&more) {
        let expected = axiom.matches(" .").count();
        assert_eq!(
            classify(&format!("{A_HAS_R_B} {axiom}")).skipped(),
            expected,
            "{axiom}"
        );
        assert_eq!(
            classify(&format!(":A rdfs:subClassOf :B . {axiom}")).skipped(),
            0,
            "{axiom}"
        );
    }
    let unmatched = ":s owl:propertyChainAxiom ( :r :t ) .";
    let c = classify(&format!("{A_HAS_R_B} {unmatched}"));
    assert_eq!(c.skipped(), 0, "no t, so the chain never applies");
}

#[cfg(feature = "rbox")]
#[test]
fn the_domain_and_range_of_a_super_property_hold_too() {
    for axiom in HIERARCHY {
        let c = classify(&format!(
            "{A_HAS_R_B} {axiom} :s rdfs:domain :D ; rdfs:range :E .
             [ owl:onProperty :s ; owl:someValuesFrom :E ] rdfs:subClassOf :F .
             :X rdfs:subClassOf [ owl:onProperty :q ; owl:someValuesFrom :B ] .
             :q rdfs:range :B . :r rdfs:range :G .
             [ owl:onProperty :q ; owl:someValuesFrom :E ] rdfs:subClassOf :F ."
        ));
        assert!(c.below("A", "D") && c.below("A", "F"), "{axiom}");
        assert!(!c.below("X", "D") && !c.below("X", "F"), "{axiom}");
        assert_eq!(c.skipped(), 0, "{axiom}");
    }
    // The range of r says nothing about its super-property.
    let c = classify(
        ":r rdfs:subPropertyOf :s ; rdfs:range :E .
         :A rdfs:subClassOf [ owl:onProperty :s ; owl:someValuesFrom :B ] .
         [ owl:onProperty :s ; owl:someValuesFrom :E ] rdfs:subClassOf :F .",
    );
    assert!(!c.below("A", "F"));
}

#[cfg(feature = "rbox")]
#[test]
fn every_chain_of_a_property_is_applied() {
    // Both chains imply s; the graph holds two owl:propertyChainAxiom triples for it.
    let c = classify(
        ":s owl:propertyChainAxiom ( :r1 :r2 ) , ( :q1 :q2 ) , ( :p ) .
         :A rdfs:subClassOf [ owl:onProperty :r1 ; owl:someValuesFrom :M ] .
         :M rdfs:subClassOf [ owl:onProperty :r2 ; owl:someValuesFrom :C ] .
         :B rdfs:subClassOf [ owl:onProperty :q1 ; owl:someValuesFrom :N ] .
         :N rdfs:subClassOf [ owl:onProperty :q2 ; owl:someValuesFrom :C ] .
         :D rdfs:subClassOf [ owl:onProperty :p ; owl:someValuesFrom :C ] .
         [ owl:onProperty :s ; owl:someValuesFrom :C ] rdfs:subClassOf :S .",
    );
    assert!(c.below("A", "S") && c.below("B", "S") && c.below("D", "S"));
    assert!(!c.below("M", "S") && !c.below("N", "S"));
    assert_eq!(c.skipped(), 0);
}

#[cfg(feature = "rbox")]
#[test]
fn a_chain_whose_last_property_lacks_the_range_is_counted() {
    // OWL 2 EL requires range(last) ⊑ range(s): only the value of `last` can be told the range.
    let base = ":A rdfs:subClassOf [ owl:onProperty :r1 ; owl:someValuesFrom
                  [ owl:onProperty :r2 ; owl:someValuesFrom :B ] ] .
                :s owl:propertyChainAxiom ( :r1 :r2 ) ; rdfs:range :D .
                [ owl:onProperty :s ; owl:someValuesFrom :D ] rdfs:subClassOf :E .";
    assert_eq!(classify(base).skipped(), 1);
    for range in [":r2 rdfs:range :D .", ":r2 rdfs:subPropertyOf :s ."] {
        let c = classify(&format!("{base} {range}"));
        assert_eq!(c.skipped(), 0, "{range}");
        assert!(c.below("A", "E"), "{range}");
    }
    let first = classify(&format!("{base} :r1 rdfs:range :D ."));
    assert_eq!(
        first.skipped(),
        1,
        "the range of the first property does not help"
    );
    let unused = ":s owl:propertyChainAxiom ( :r1 :r2 ) ; rdfs:range :D .";
    assert_eq!(classify(&format!("{A_HAS_R_B} {unused}")).skipped(), 0);
}

#[cfg(feature = "abox")]
#[test]
fn assertions_carry_domain_and_range_to_the_individuals() {
    use sparq_reason_el::realize;
    let (dict, triples) = parse(
        ":r rdfs:domain :D ; rdfs:range [ owl:intersectionOf ( :E :F ) ] . :a :r :b .
         :note a owl:AnnotationProperty ; rdfs:domain :D . :c :note :b . :q a owl:FunctionalProperty .",
    );
    let r = realize(&dict, &triples);
    let is_a = |a: &str, c: &str| r.type_assertions().contains(&(id(&dict, a), id(&dict, c)));
    assert!(is_a("a", "D") && !is_a("a", "E"));
    assert!(is_a("b", "E") && is_a("b", "F"));
    assert!(!is_a("b", "D") && !is_a("c", "D"));
    // An assertion can use any property, so nothing is known to be empty.
    assert_eq!(r.report().skipped_axioms, 1);
}

#[cfg(feature = "rbox")]
#[test]
fn an_equivalent_property_is_emitted_as_two_inclusions() {
    // W3C test case WebOnt-equivalentProperty-002.
    let (mut dict, mut triples) = parse(":r a owl:ObjectProperty ; owl:equivalentProperty :s .");
    let (r, s) = (id(&dict, "r"), id(&dict, "s"));
    sparq_reason_el::classify_graph(&mut dict, &mut triples);
    let sub = "http://www.w3.org/2000/01/rdf-schema#subPropertyOf";
    let sub = dict.lookup(&Term::NamedNode(NamedNode::new_unchecked(sub)));
    assert!(triples.contains(&[r, sub, s]) && triples.contains(&[s, sub, r]));
}

#[cfg(feature = "abox")]
#[test]
fn an_individual_is_related_to_itself_by_a_reflexive_property() {
    // W3C test case New-Feature-ReflexiveProperty-001.
    let (dict, triples) = parse(":r a owl:ReflexiveProperty . :a a owl:NamedIndividual .");
    let realized = sparq_reason_el::realize(&dict, &triples);
    assert_eq!(
        realized.self_assertions(),
        [(id(&dict, "a"), id(&dict, "r"))]
    );
}
